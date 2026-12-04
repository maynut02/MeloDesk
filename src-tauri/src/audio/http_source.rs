use crate::audio::{
    is_allowed_stream_url, lock_unpoison, parse_probe_headers, read_response_into_bounded,
    wait_atomic_cancel, StreamBodyError,
};
use reqwest::header::{HeaderName, HeaderValue, CONTENT_LENGTH, CONTENT_RANGE, RANGE};
use reqwest::StatusCode;
use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom, Write as _};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use symphonia::core::io::MediaSource;
use tokio::sync::watch;

pub(crate) const CHUNK_SIZE: usize = 256 * 1024; // 256 KiB
const MAX_CACHED_CHUNKS: usize = 32; // 8 MiB max RAM per active stream
const MAX_FULL_BODY_BYTES: usize = 64 * 1024 * 1024; // 64 MiB hard cap on 200 OK fallback
const MAX_RETRIES: usize = 3;
const CHUNK_TIMEOUT: Duration = Duration::from_secs(15);
const UNKNOWN_TOTAL_LEN: u64 = u64::MAX;

/// Formats an HTTP `Range: bytes=start-end` header value on the stack with zero heap allocation.
#[inline]
pub(crate) fn format_range_header(start: u64, end: u64) -> HeaderValue {
    let mut buf = [0u8; 48];
    let mut cursor = io::Cursor::new(&mut buf[..]);
    let _ = write!(cursor, "bytes={start}-{end}");
    let len = cursor.position() as usize;
    HeaderValue::from_bytes(&buf[..len]).expect("ASCII range header")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentRangeInfo {
    pub start: u64,
    pub end: Option<u64>,
    pub total: Option<u64>,
}

/// Parses an HTTP `Content-Range` header such as:
/// - `bytes 0-262143/3456789`
/// - `bytes 0-262143/*`
/// - `bytes */3456789`
pub fn parse_content_range(header: &str) -> Option<ContentRangeInfo> {
    let trimmed = header.trim();
    let rest = trimmed
        .strip_prefix("bytes ")
        .or_else(|| trimmed.strip_prefix("BYTES "))?;
    let (range_part, total_part) = rest.split_once('/')?;
    let total = match total_part.trim() {
        "*" => None,
        digits => Some(digits.parse::<u64>().ok()?),
    };

    if range_part.trim() == "*" {
        return Some(ContentRangeInfo {
            start: 0,
            end: None,
            total,
        });
    }

    let (start_s, end_s) = range_part.split_once('-')?;
    let start = start_s.trim().parse::<u64>().ok()?;
    let end = end_s.trim().parse::<u64>().ok()?;
    if start > end {
        return None;
    }
    if let Some(t) = total {
        if end >= t {
            return None;
        }
    }
    Some(ContentRangeInfo {
        start,
        end: Some(end),
        total,
    })
}

/// Validates a 206 Partial Content `Content-Range` span against the requested `[req_start..=req_end]`
/// range and returns `(cr_span, min_expected_len)` so truncated bodies (including `bytes 0-N/*` with
/// unknown total) can never poison the chunk cache or `total_len`.
pub(crate) fn validate_206_range_span(
    cr_info: ContentRangeInfo,
    req_start: u64,
    req_end: u64,
    known_total: Option<u64>,
    max_chunk: usize,
) -> Option<(usize, usize)> {
    let cr_end = cr_info.end?;
    if cr_info.start != req_start {
        return None;
    }
    let cr_span = cr_end
        .checked_sub(cr_info.start)
        .and_then(|d| d.checked_add(1))
        .and_then(|n| usize::try_from(n).ok())
        .filter(|&span| span > 0 && span <= max_chunk)?;
    let effective_total = cr_info.total.or(known_total);
    let expected_from_total = effective_total
        .filter(|&t| t > req_start)
        .map(|total| (req_end.min(total - 1) - req_start + 1) as usize);
    let min_expected = expected_from_total.map_or(cr_span, |e| e.max(cr_span));
    Some((cr_span, min_expected))
}

/// Computes `(start, end)` inclusive byte bounds for `chunk_index` using checked arithmetic,
/// returning `None` on overflow or if `start` is already at/beyond `known_total`.
fn chunk_byte_bounds(chunk_index: u64, known_total: Option<u64>) -> Option<(u64, u64)> {
    let start = chunk_index.checked_mul(CHUNK_SIZE as u64)?;
    if let Some(total) = known_total {
        if start >= total {
            return None;
        }
    }
    let max_end = start.checked_add(CHUNK_SIZE as u64 - 1)?;
    let end = match known_total {
        Some(total) if total > 0 => max_end.min(total - 1),
        _ => max_end,
    };
    Some((start, end))
}

#[derive(Debug)]
struct CachedChunk {
    data: Arc<Vec<u8>>,
    last_used: u64,
}

#[derive(Debug)]
struct ChunkCache {
    total_len: Option<u64>,
    max_chunks: usize,
    clock: u64,
    chunks: HashMap<u64, CachedChunk>,
    in_flight: HashMap<u64, watch::Sender<bool>>,
}

impl ChunkCache {
    fn new(total_len: Option<u64>, max_chunks: usize) -> Self {
        let cap = max_chunks.max(1);
        Self {
            total_len,
            max_chunks: cap,
            clock: 0,
            chunks: HashMap::with_capacity(cap.min(MAX_CACHED_CHUNKS) + 1),
            in_flight: HashMap::with_capacity(4),
        }
    }

    fn get(&mut self, index: u64) -> Option<Arc<Vec<u8>>> {
        self.clock = self.clock.wrapping_add(1);
        let tick = self.clock;
        let entry = self.chunks.get_mut(&index)?;
        entry.last_used = tick;
        Some(Arc::clone(&entry.data))
    }

    fn insert(&mut self, index: u64, data: Vec<u8>) -> Arc<Vec<u8>> {
        self.insert_arc(index, Arc::new(data))
    }

    fn insert_arc(&mut self, index: u64, arc: Arc<Vec<u8>>) -> Arc<Vec<u8>> {
        self.clock = self.clock.wrapping_add(1);
        let tick = self.clock;
        self.chunks.insert(
            index,
            CachedChunk {
                data: Arc::clone(&arc),
                last_used: tick,
            },
        );
        self.in_flight.remove(&index);
        self.evict_if_needed();
        arc
    }

    fn insert_if_room(&mut self, index: u64, data: Vec<u8>) {
        if self.chunks.len() >= self.max_chunks || self.chunks.contains_key(&index) {
            return;
        }
        self.clock = self.clock.wrapping_add(1);
        let tick = self.clock;
        self.chunks.insert(
            index,
            CachedChunk {
                data: Arc::new(data),
                last_used: tick,
            },
        );
    }

    fn evict_if_needed(&mut self) {
        while self.chunks.len() > self.max_chunks {
            if let Some((&oldest_idx, _)) = self.chunks.iter().min_by_key(|(_, v)| v.last_used) {
                self.chunks.remove(&oldest_idx);
            } else {
                break;
            }
        }
    }
}

#[derive(Debug)]
pub enum SourceOpenError {
    Forbidden(u16),
    HttpStatus(u16),
    Cancelled,
    Network(String),
}

impl std::fmt::Display for SourceOpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Forbidden(code) => write!(f, "HTTP {code} forbidden/gone"),
            Self::HttpStatus(code) => write!(f, "HTTP {code}"),
            Self::Cancelled => write!(f, "cancelled"),
            Self::Network(msg) => write!(f, "{msg}"),
        }
    }
}

struct SharedSource {
    url: String,
    headers: Vec<(HeaderName, HeaderValue)>,
    http: reqwest::Client,
    cancel: Arc<AtomicBool>,
    cancel_rx: Option<watch::Receiver<bool>>,
    dropped: AtomicBool,
    dropped_tx: watch::Sender<bool>,
    total_len: AtomicU64,
    cache: Mutex<ChunkCache>,
}

/// Ensures every in-flight chunk entry is unconditionally removed and waiters are woken
/// on success, error, cancellation, or task drop (even if `cache` mutex was previously poisoned).
struct InFlightGuard {
    shared: Arc<SharedSource>,
    chunk_index: u64,
    tx: Option<watch::Sender<bool>>,
}

impl InFlightGuard {
    fn complete(mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(true);
        }
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            lock_unpoison(&self.shared.cache)
                .in_flight
                .remove(&self.chunk_index);
            let _ = tx.send(true);
        }
    }
}

impl SharedSource {
    #[inline]
    fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed) || self.dropped.load(Ordering::Acquire)
    }

    async fn wait_cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        let mut drop_rx = self.dropped_tx.subscribe();
        if let Some(ref rx) = self.cancel_rx {
            let mut cancel_rx = rx.clone();
            tokio::select! {
                _ = drop_rx.wait_for(|&d| d) => {}
                _ = cancel_rx.wait_for(|&c| c) => {}
            }
        } else {
            tokio::select! {
                _ = drop_rx.wait_for(|&d| d) => {}
                _ = wait_atomic_cancel(&self.cancel) => {}
            }
        }
    }

    #[inline]
    fn total_len(&self) -> Option<u64> {
        match self.total_len.load(Ordering::Acquire) {
            UNKNOWN_TOTAL_LEN => None,
            n => Some(n),
        }
    }

    #[inline]
    fn set_total_len(&self, total: u64) {
        if total != UNKNOWN_TOTAL_LEN {
            self.total_len.store(total, Ordering::Release);
        }
    }

    async fn fetch_chunk_async(
        self: &Arc<Self>,
        chunk_index: u64,
    ) -> Result<Arc<Vec<u8>>, SourceOpenError> {
        enum Action {
            Hit(Arc<Vec<u8>>),
            Wait(watch::Receiver<bool>),
            Fetch(InFlightGuard),
            Eof,
        }

        loop {
            if self.is_cancelled() {
                return Err(SourceOpenError::Cancelled);
            }

            let Some(start) = chunk_index.checked_mul(CHUNK_SIZE as u64) else {
                return Ok(Arc::new(Vec::new()));
            };
            if start.checked_add(CHUNK_SIZE as u64 - 1).is_none() {
                return Ok(Arc::new(Vec::new()));
            }
            let action = {
                let mut guard = lock_unpoison(&self.cache);
                if let Some(cached) = guard.get(chunk_index) {
                    Action::Hit(cached)
                } else if let Some(tx) = guard.in_flight.get(&chunk_index) {
                    Action::Wait(tx.subscribe())
                } else if guard.total_len.is_some_and(|total| start >= total) {
                    Action::Eof
                } else {
                    let (tx, _rx) = watch::channel(false);
                    guard.in_flight.insert(chunk_index, tx.clone());
                    Action::Fetch(InFlightGuard {
                        shared: Arc::clone(self),
                        chunk_index,
                        tx: Some(tx),
                    })
                }
            };

            match action {
                Action::Hit(arc) => return Ok(arc),
                Action::Eof => return Ok(Arc::new(Vec::new())),
                Action::Wait(mut rx) => {
                    let waited = race_with_cancel(
                        async move {
                            let _ = rx.wait_for(|&done| done).await;
                        },
                        self,
                    )
                    .await;
                    if waited.is_none() {
                        return Err(SourceOpenError::Cancelled);
                    }
                    // Loop back to read from cache (or take over if the in-flight prefetch failed).
                }
                Action::Fetch(in_flight_guard) => {
                    return self.execute_chunk_fetch(chunk_index, in_flight_guard).await;
                }
            }
        }
    }

    async fn execute_chunk_fetch(
        self: &Arc<Self>,
        chunk_index: u64,
        in_flight_guard: InFlightGuard,
    ) -> Result<Arc<Vec<u8>>, SourceOpenError> {
        let known_total = self.total_len();
        let Some((start, end)) = chunk_byte_bounds(chunk_index, known_total) else {
            return Ok(Arc::new(Vec::new()));
        };

        let mut last_err = SourceOpenError::Network("request failed".to_string());

        for attempt in 0..MAX_RETRIES {
            if self.is_cancelled() {
                return Err(SourceOpenError::Cancelled);
            }

            if attempt > 0 {
                let backoff = Duration::from_millis(250 * (1u64 << (attempt - 1)));
                if !sleep_cancellable(backoff, self).await {
                    return Err(SourceOpenError::Cancelled);
                }
            }

            let mut req = self
                .http
                .get(&self.url)
                .timeout(CHUNK_TIMEOUT)
                .header(RANGE, format_range_header(start, end));

            for (name, val) in &self.headers {
                req = req.header(name.clone(), val.clone());
            }

            let resp_res = race_with_cancel(req.send(), self).await;
            let resp = match resp_res {
                None => return Err(SourceOpenError::Cancelled),
                Some(Ok(r)) => r,
                Some(Err(err)) => {
                    last_err = SourceOpenError::Network(err.to_string());
                    continue;
                }
            };

            let status = resp.status();
            if status == StatusCode::FORBIDDEN
                || status == StatusCode::UNAUTHORIZED
                || status == StatusCode::GONE
            {
                return Err(SourceOpenError::Forbidden(status.as_u16()));
            }

            if status == StatusCode::RANGE_NOT_SATISFIABLE {
                if let Some(cr) = resp
                    .headers()
                    .get(CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(parse_content_range)
                {
                    if let Some(total) = cr.total {
                        self.set_total_len(total);
                        lock_unpoison(&self.cache).total_len = Some(total);
                    }
                }
                return Ok(Arc::new(Vec::new()));
            }

            if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
                last_err = SourceOpenError::HttpStatus(status.as_u16());
                continue;
            }

            if status != StatusCode::PARTIAL_CONTENT && status != StatusCode::OK {
                return Err(SourceOpenError::HttpStatus(status.as_u16()));
            }

            // If server ignored Range and returned 200 OK for the whole file, stream with a hard
            // 64 MiB ceiling so a hostile or misconfigured server can never OOM-abort the process.
            if status == StatusCode::OK {
                let declared_len = resp
                    .headers()
                    .get(CONTENT_LENGTH)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.parse::<u64>().ok());
                if declared_len.is_some_and(|n| n > MAX_FULL_BODY_BYTES as u64) {
                    return Err(SourceOpenError::Network(format!(
                        "200 OK body exceeds {MAX_FULL_BODY_BYTES} byte limit"
                    )));
                }
                let init_cap = declared_len
                    .map(|n| (n as usize).min(MAX_FULL_BODY_BYTES))
                    .unwrap_or(0)
                    .min(CHUNK_SIZE);
                let mut raw = Vec::with_capacity(init_cap);
                match read_response_into_bounded(
                    resp,
                    &mut raw,
                    MAX_FULL_BODY_BYTES,
                    self.wait_cancelled(),
                )
                .await
                {
                    Ok(()) => {}
                    Err(StreamBodyError::Cancelled) => return Err(SourceOpenError::Cancelled),
                    Err(StreamBodyError::TooLarge) => {
                        return Err(SourceOpenError::Network(format!(
                            "200 OK response exceeded {MAX_FULL_BODY_BYTES} byte limit"
                        )));
                    }
                    Err(StreamBodyError::Network(err)) => {
                        last_err = SourceOpenError::Network(err.to_string());
                        continue;
                    }
                }
                let full_len = declared_len.unwrap_or(raw.len() as u64);
                self.set_total_len(full_len);
                let mut guard = lock_unpoison(&self.cache);
                if self.is_cancelled() {
                    return Err(SourceOpenError::Cancelled);
                }
                guard.total_len = Some(full_len);
                let Ok(start_usize) = usize::try_from(start) else {
                    guard.in_flight.remove(&chunk_index);
                    drop(guard);
                    in_flight_guard.complete();
                    return Ok(Arc::new(Vec::new()));
                };
                if start_usize >= raw.len() {
                    guard.in_flight.remove(&chunk_index);
                    drop(guard);
                    in_flight_guard.complete();
                    return Ok(Arc::new(Vec::new()));
                }
                let slice_end = start_usize.saturating_add(CHUNK_SIZE).min(raw.len());
                let arc = guard.insert(chunk_index, raw[start_usize..slice_end].to_vec());
                let mut next_offset = slice_end;
                let mut next_idx = chunk_index.checked_add(1);
                while next_offset < raw.len() && guard.chunks.len() < guard.max_chunks {
                    let Some(idx) = next_idx else {
                        break;
                    };
                    let end_off = next_offset.saturating_add(CHUNK_SIZE).min(raw.len());
                    guard.insert_if_room(idx, raw[next_offset..end_off].to_vec());
                    next_offset = end_off;
                    next_idx = idx.checked_add(1);
                }
                drop(guard);
                in_flight_guard.complete();
                return Ok(arc);
            }

            // Require a valid Content-Range header matching our requested byte offset on 206.
            let Some(cr_info) = resp
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_content_range)
            else {
                last_err = SourceOpenError::Network(format!(
                    "missing or invalid Content-Range on 206 for chunk {chunk_index}"
                ));
                continue;
            };
            let Some((cr_span, min_expected)) =
                validate_206_range_span(cr_info, start, end, known_total, CHUNK_SIZE)
            else {
                return Err(SourceOpenError::Network(format!(
                    "mismatched 206 Content-Range start {} (expected {start})",
                    cr_info.start
                )));
            };
            if resp.content_length().is_some_and(|n| n > CHUNK_SIZE as u64) {
                return Err(SourceOpenError::Network(format!(
                    "oversized 206 Content-Length for chunk {chunk_index}"
                )));
            }
            let discovered_total = cr_info.total;

            // Stream 206 Partial Content frames directly into a single exact-sized Vec<u8>,
            // hoisting cancel once across the full body read and aborting immediately if > CHUNK_SIZE.
            let cap_hint = resp
                .content_length()
                .map(|n| n as usize)
                .unwrap_or(cr_span)
                .min(CHUNK_SIZE);
            let mut body_buf = Vec::with_capacity(cap_hint);
            match read_response_into_bounded(resp, &mut body_buf, CHUNK_SIZE, self.wait_cancelled())
                .await
            {
                Ok(()) => {}
                Err(StreamBodyError::Cancelled) => return Err(SourceOpenError::Cancelled),
                Err(StreamBodyError::TooLarge) => {
                    return Err(SourceOpenError::Network(format!(
                        "oversized 206 chunk {chunk_index}: exceeded {CHUNK_SIZE} bytes"
                    )));
                }
                Err(StreamBodyError::Network(err)) => {
                    last_err = SourceOpenError::Network(err.to_string());
                    continue;
                }
            }

            // Verify 206 Partial Content returned the exact declared Content-Range span (and full
            // expected range) before caching, preventing premature EOF or total_len cache poisoning.
            if body_buf.len() != cr_span || body_buf.len() < min_expected {
                last_err = SourceOpenError::Network(format!(
                    "truncated 206 chunk {chunk_index}: got {} bytes (range span {cr_span}, expected >= {min_expected})",
                    body_buf.len()
                ));
                continue;
            }

            let resolved_total = discovered_total.or_else(|| {
                if body_buf.len() < CHUNK_SIZE {
                    start.checked_add(body_buf.len() as u64)
                } else {
                    None
                }
            });
            if let Some(total) = resolved_total {
                self.set_total_len(total);
            }

            let mut guard = lock_unpoison(&self.cache);
            if self.is_cancelled() {
                return Err(SourceOpenError::Cancelled);
            }
            if let Some(total) = resolved_total {
                guard.total_len = Some(total);
            }
            let arc = guard.insert(chunk_index, body_buf);
            drop(guard);
            in_flight_guard.complete();
            return Ok(arc);
        }

        Err(last_err)
    }

    fn spawn_prefetch(self: &Arc<Self>, runtime: &tokio::runtime::Handle, next_chunk: u64) {
        if self.is_cancelled() {
            return;
        }
        let Some(next_start) = next_chunk.checked_mul(CHUNK_SIZE as u64) else {
            return;
        };
        if next_start.checked_add(CHUNK_SIZE as u64 - 1).is_none() {
            return;
        }
        if let Some(total) = self.total_len() {
            if next_start >= total {
                return;
            }
        }
        let tx = {
            let mut guard = lock_unpoison(&self.cache);
            if guard.chunks.contains_key(&next_chunk) || guard.in_flight.contains_key(&next_chunk) {
                return;
            }
            if let Some(total) = guard.total_len {
                if next_start >= total {
                    return;
                }
            }
            let (tx, _rx) = watch::channel(false);
            guard.in_flight.insert(next_chunk, tx.clone());
            tx
        };

        let shared = Arc::clone(self);
        runtime.spawn(async move {
            let guard = InFlightGuard {
                shared: Arc::clone(&shared),
                chunk_index: next_chunk,
                tx: Some(tx),
            };
            let _ = shared.execute_chunk_fetch(next_chunk, guard).await;
        });
    }
}

async fn sleep_cancellable(total: Duration, shared: &SharedSource) -> bool {
    tokio::select! {
        biased;
        _ = shared.wait_cancelled() => false,
        _ = tokio::time::sleep(total) => !shared.is_cancelled(),
    }
}

async fn race_with_cancel<F, T>(fut: F, shared: &SharedSource) -> Option<T>
where
    F: std::future::Future<Output = T>,
{
    if shared.is_cancelled() {
        return None;
    }
    tokio::select! {
        biased;
        res = fut => Some(res),
        _ = shared.wait_cancelled() => None,
    }
}

pub struct HttpRangeMediaSource {
    shared: Arc<SharedSource>,
    runtime: tokio::runtime::Handle,
    pos: u64,
    current_chunk: Option<(u64, Arc<Vec<u8>>)>,
    last_prefetched_chunk: Option<u64>,
}

impl HttpRangeMediaSource {
    /// Opens an HTTP range-backed media source and prefetches chunk 0 immediately
    /// so we verify accessibility (e.g. catch HTTP 403) and discover exact `byte_len`.
    #[cfg(test)]
    pub fn open(
        url: String,
        headers: Vec<(String, String)>,
        known_len: Option<u64>,
        http: reqwest::Client,
        runtime: tokio::runtime::Handle,
        cancel: Arc<AtomicBool>,
    ) -> Result<Self, SourceOpenError> {
        Self::open_with_initial_chunk(url, headers, known_len, None, http, runtime, cancel, None)
    }

    /// Opens an HTTP range-backed media source, optionally seeded with an already-verified
    /// Chunk 0 fetched during stream resolution to avoid an extra sequential CDN round-trip.
    #[allow(clippy::too_many_arguments)]
    pub fn open_with_initial_chunk(
        url: String,
        headers: Vec<(String, String)>,
        known_len: Option<u64>,
        initial_chunk: Option<Arc<Vec<u8>>>,
        http: reqwest::Client,
        runtime: tokio::runtime::Handle,
        cancel: Arc<AtomicBool>,
        cancel_rx: Option<watch::Receiver<bool>>,
    ) -> Result<Self, SourceOpenError> {
        if !is_allowed_stream_url(&url) {
            return Err(SourceOpenError::Network("disallowed stream URL".to_string()));
        }
        Self::open_with_initial_chunk_unchecked(
            url,
            headers,
            known_len,
            initial_chunk,
            http,
            runtime,
            cancel,
            cancel_rx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn open_with_initial_chunk_unchecked(
        url: String,
        headers: Vec<(String, String)>,
        known_len: Option<u64>,
        initial_chunk: Option<Arc<Vec<u8>>>,
        http: reqwest::Client,
        runtime: tokio::runtime::Handle,
        cancel: Arc<AtomicBool>,
        cancel_rx: Option<watch::Receiver<bool>>,
    ) -> Result<Self, SourceOpenError> {
        let parsed_headers = parse_probe_headers(&headers);
        let init_len = known_len.filter(|&n| n > 0 && n != UNKNOWN_TOTAL_LEN);
        let (dropped_tx, _) = watch::channel(false);
        let shared = Arc::new(SharedSource {
            url,
            headers: parsed_headers,
            http,
            cancel,
            cancel_rx,
            dropped: AtomicBool::new(false),
            dropped_tx,
            total_len: AtomicU64::new(init_len.unwrap_or(UNKNOWN_TOTAL_LEN)),
            cache: Mutex::new(ChunkCache::new(init_len, MAX_CACHED_CHUNKS)),
        });

        // Seed Chunk 0 directly ONLY when pre-warmed with either a full CHUNK_SIZE block or
        // the exact full stream length (AD-12: never cache a partial non-final Chunk 0).
        let valid_prewarm = initial_chunk.filter(|c| {
            !c.is_empty()
                && c.len() <= CHUNK_SIZE
                && (c.len() == CHUNK_SIZE || init_len.is_some_and(|t| c.len() as u64 == t))
        });
        let chunk0 = if let Some(prewarmed) = valid_prewarm {
            if shared.is_cancelled() {
                return Err(SourceOpenError::Cancelled);
            }
            lock_unpoison(&shared.cache).insert_arc(0, prewarmed)
        } else {
            runtime.block_on(shared.fetch_chunk_async(0))?
        };
        // Kick off background prefetch for chunk 1 immediately.
        shared.spawn_prefetch(&runtime, 1);

        Ok(Self {
            shared,
            runtime,
            pos: 0,
            current_chunk: Some((0, chunk0)),
            last_prefetched_chunk: Some(1),
        })
    }

    fn fetch_chunk(&self, chunk_index: u64) -> io::Result<Arc<Vec<u8>>> {
        if self.shared.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }

        if let Some(cached) = lock_unpoison(&self.shared.cache).get(chunk_index) {
            return Ok(cached);
        }

        self.runtime
            .block_on(self.shared.fetch_chunk_async(chunk_index))
            .map_err(|err| match err {
                SourceOpenError::Cancelled => {
                    io::Error::new(io::ErrorKind::Interrupted, "cancelled")
                }
                SourceOpenError::Forbidden(code) => io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("HTTP {code} reading audio stream"),
                ),
                SourceOpenError::HttpStatus(code) => io::Error::other(format!("HTTP {code}")),
                SourceOpenError::Network(msg) => io::Error::new(io::ErrorKind::BrokenPipe, msg),
            })
    }
}

impl Drop for HttpRangeMediaSource {
    fn drop(&mut self) {
        self.current_chunk = None;
        self.shared.dropped.store(true, Ordering::Release);
        let _ = self.shared.dropped_tx.send(true);
        lock_unpoison(&self.shared.cache).chunks.clear();
    }
}

impl Read for HttpRangeMediaSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.shared.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }

        if let Some(total) = self.shared.total_len() {
            if self.pos >= total {
                return Ok(0);
            }
        }

        let chunk_index = self.pos / CHUNK_SIZE as u64;
        let offset_in_chunk = (self.pos % CHUNK_SIZE as u64) as usize;

        // Hot path: stay inside the already-held current chunk with zero mutex locks or prefetch checks.
        let needs_load = !matches!(self.current_chunk, Some((idx, _)) if idx == chunk_index);
        if needs_load {
            let chunk = self.fetch_chunk(chunk_index)?;
            self.current_chunk = Some((chunk_index, chunk));
            if let Some(next_chunk) = chunk_index.checked_add(1) {
                if self.last_prefetched_chunk != Some(next_chunk) {
                    self.last_prefetched_chunk = Some(next_chunk);
                    self.shared.spawn_prefetch(&self.runtime, next_chunk);
                }
            }
        }

        let Some((_, chunk)) = self.current_chunk.as_ref() else {
            return Ok(0);
        };
        if offset_in_chunk >= chunk.len() {
            return Ok(0);
        }

        let available = chunk.len() - offset_in_chunk;
        let to_copy = available.min(buf.len());
        buf[..to_copy].copy_from_slice(&chunk[offset_in_chunk..offset_in_chunk + to_copy]);
        self.pos = self.pos.saturating_add(to_copy as u64);

        Ok(to_copy)
    }
}

impl Seek for HttpRangeMediaSource {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        if self.shared.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }

        let target: i128 = match style {
            SeekFrom::Start(offset) => offset as i128,
            SeekFrom::Current(delta) => (self.pos as i128) + (delta as i128),
            SeekFrom::End(delta) => {
                let total = match self.shared.total_len() {
                    Some(n) => n,
                    None => {
                        let _ = self.fetch_chunk(0)?;
                        self.shared.total_len().ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::Unsupported,
                                "stream length unknown for SeekFrom::End",
                            )
                        })?
                    }
                };
                (total as i128) + (delta as i128)
            }
        };

        let pos = u64::try_from(target).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek position out of valid u64 range",
            )
        })?;

        self.pos = pos;
        Ok(self.pos)
    }
}

impl MediaSource for HttpRangeMediaSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        self.shared.total_len()
    }
}

// Compile-time check ensuring HttpRangeMediaSource satisfies MediaSource (Read + Seek + Send + Sync).
const _: fn() = || {
    fn assert_media_source<T: MediaSource>() {}
    assert_media_source::<HttpRangeMediaSource>();
};

#[cfg(test)]
pub(crate) mod prop_bridge {
    use super::*;

    pub(crate) const CHUNK_SIZE: usize = super::CHUNK_SIZE;

    pub(crate) fn chunk_byte_bounds(
        chunk_index: u64,
        known_total: Option<u64>,
    ) -> Option<(u64, u64)> {
        super::chunk_byte_bounds(chunk_index, known_total)
    }

    pub(crate) fn format_range_header(start: u64, end: u64) -> String {
        super::format_range_header(start, end)
            .to_str()
            .unwrap_or("")
            .to_string()
    }

    pub(crate) fn parse_content_range(header: &str) -> Option<(u64, Option<u64>, Option<u64>)> {
        let info = super::parse_content_range(header)?;
        Some((info.start, info.end, info.total))
    }

    pub(crate) fn validate_206_range_span(
        start: u64,
        end: Option<u64>,
        total: Option<u64>,
        req_start: u64,
        req_end: u64,
        known_total: Option<u64>,
        max_chunk: usize,
    ) -> Option<(usize, usize)> {
        super::validate_206_range_span(
            ContentRangeInfo { start, end, total },
            req_start,
            req_end,
            known_total,
            max_chunk,
        )
    }

    pub(crate) struct TestLruCache(ChunkCache);

    impl TestLruCache {
        pub(crate) fn new(max_chunks: usize) -> Self {
            Self(ChunkCache::new(None, max_chunks))
        }
        pub(crate) fn insert(&mut self, idx: u64, data: Vec<u8>) {
            self.0.insert(idx, data);
        }
        pub(crate) fn get(&mut self, idx: u64) -> Option<Arc<Vec<u8>>> {
            self.0.get(idx)
        }
        pub(crate) fn len(&self) -> usize {
            self.0.chunks.len()
        }
    }

    /// Exercises AD-12 (short Chunk 0 rejected -> falls back to HTTP and receives immediate 403,
    /// whereas exact-length Chunk 0 is accepted without hitting HTTP).
    pub(crate) fn open_short_chunk0_rejected(
        forbidden_url: &str,
        initial_len: usize,
        total_len: u64,
        rt: tokio::runtime::Handle,
    ) -> bool {
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let short_res = HttpRangeMediaSource::open_with_initial_chunk_unchecked(
            forbidden_url.to_string(),
            Vec::new(),
            Some(total_len),
            Some(Arc::new(vec![0u8; initial_len])),
            http.clone(),
            rt.clone(),
            Arc::new(AtomicBool::new(false)),
            None,
        );
        if !matches!(short_res, Err(SourceOpenError::Forbidden(403))) {
            return false;
        }
        // Conversely, an exact-length full Chunk 0 MUST be accepted directly (no HTTP 403 hit).
        let exact_len = (total_len as usize).min(CHUNK_SIZE);
        let ok_res = HttpRangeMediaSource::open_with_initial_chunk_unchecked(
            forbidden_url.to_string(),
            Vec::new(),
            Some(total_len),
            Some(Arc::new(vec![0u8; exact_len])),
            http,
            rt,
            Arc::new(AtomicBool::new(false)),
            None,
        );
        ok_res.is_ok()
    }

    pub(crate) fn test_poisoned_inflight_guard_recovery(chunk_idx: u64) -> Result<(), String> {
        let shared = Arc::new(SharedSource {
            url: "http://127.0.0.1:9/poison".to_string(),
            headers: Vec::new(),
            http: reqwest::Client::builder().no_proxy().build().unwrap(),
            cancel: Arc::new(AtomicBool::new(false)),
            cancel_rx: None,
            dropped: AtomicBool::new(false),
            dropped_tx: tokio::sync::watch::channel(false).0,
            total_len: AtomicU64::new(1024),
            cache: Mutex::new(ChunkCache::new(Some(1024), 4)),
        });
        let (tx, mut rx) = tokio::sync::watch::channel(false);
        let (tx_map, _) = tokio::sync::watch::channel(false);
        lock_unpoison(&shared.cache)
            .in_flight
            .insert(chunk_idx, tx_map);
        let s_clone = Arc::clone(&shared);
        let _ = std::thread::spawn(move || {
            let _g = s_clone.cache.lock().unwrap();
            panic!("intentional poison for AD-15");
        })
        .join();
        assert!(shared.cache.is_poisoned());
        {
            let _guard = InFlightGuard {
                shared: Arc::clone(&shared),
                chunk_index: chunk_idx,
                tx: Some(tx),
            };
        }
        if lock_unpoison(&shared.cache).in_flight.contains_key(&chunk_idx) {
            return Err("InFlightGuard::drop failed to remove entry after cache poison".into());
        }
        if !*rx.borrow_and_update() {
            return Err("InFlightGuard::drop failed to notify watch waiter".into());
        }
        Ok(())
    }

    pub(crate) fn test_seek_bounds(
        total_len: u64,
        seek_from: std::io::SeekFrom,
        rt: tokio::runtime::Handle,
    ) -> std::io::Result<u64> {
        use std::io::Seek;
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut src = HttpRangeMediaSource::open_with_initial_chunk_unchecked(
            "https://rr1.googlevideo.com/videoplayback".to_string(),
            Vec::new(),
            Some(total_len),
            Some(Arc::new(vec![0u8; (total_len as usize).min(CHUNK_SIZE)])),
            http,
            rt,
            Arc::new(AtomicBool::new(false)),
            None,
        )
        .map_err(|_| std::io::Error::other("open failed"))?;
        src.seek(seek_from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_content_range_headers() {
        assert_eq!(
            parse_content_range("bytes 0-262143/3456789"),
            Some(ContentRangeInfo {
                start: 0,
                end: Some(262_143),
                total: Some(3_456_789),
            })
        );
        assert_eq!(
            parse_content_range("bytes 100-199/*"),
            Some(ContentRangeInfo {
                start: 100,
                end: Some(199),
                total: None,
            })
        );
        assert_eq!(
            parse_content_range("bytes */1024"),
            Some(ContentRangeInfo {
                start: 0,
                end: None,
                total: Some(1024),
            })
        );
        assert_eq!(parse_content_range("invalid"), None);
    }

    #[test]
    fn lru_chunk_cache_enforces_max_capacity_and_updates_recency() {
        let mut cache = ChunkCache::new(Some(10 * CHUNK_SIZE as u64), 3);
        cache.insert(0, vec![0]);
        cache.insert(1, vec![1]);
        cache.insert(2, vec![2]);

        // Touch chunk 0 so chunk 1 becomes the least recently used.
        assert_eq!(cache.get(0).as_deref(), Some(&vec![0]));

        // Inserting chunk 3 must evict chunk 1 (not chunk 0).
        cache.insert(3, vec![3]);
        assert_eq!(cache.chunks.len(), 3);
        assert!(cache.chunks.contains_key(&0));
        assert!(!cache.chunks.contains_key(&1));
        assert!(cache.chunks.contains_key(&2));
        assert!(cache.chunks.contains_key(&3));
    }

    #[test]
    fn inflight_dedup_prevents_duplicate_chunk_gets_and_drop_clears_cache() {
        use crate::audio::test_support::{MockRangeAction, MockRangeServer};
        use std::sync::atomic::AtomicUsize;

        let total_size = CHUNK_SIZE * 2 + 1234;
        let payload: Arc<Vec<u8>> = Arc::new((0..total_size).map(|i| (i % 251) as u8).collect());
        let chunk1_hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&chunk1_hits);
        let srv = MockRangeServer::spawn(Arc::clone(&payload), move |start, _| {
            if start == CHUNK_SIZE {
                hits_srv.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(45));
            }
            MockRangeAction::Serve206
        });

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let url = srv.url();

        // 1. Concurrent fetches for chunk 1 must deduplicate to exactly 1 HTTP GET.
        let (dropped_tx, _) = watch::channel(false);
        let shared = Arc::new(SharedSource {
            url: url.clone(),
            headers: Vec::new(),
            http: http.clone(),
            cancel: Arc::clone(&cancel),
            cancel_rx: None,
            dropped: AtomicBool::new(false),
            dropped_tx,
            total_len: AtomicU64::new(UNKNOWN_TOTAL_LEN),
            cache: Mutex::new(ChunkCache::new(None, MAX_CACHED_CHUNKS)),
        });
        let (r1, r2) = rt.block_on(async {
            tokio::join!(shared.fetch_chunk_async(1), shared.fetch_chunk_async(1))
        });
        let c1 = r1.expect("first fetch");
        let c2 = r2.expect("second fetch");
        assert!(Arc::ptr_eq(&c1, &c2), "deduped fetches must return same Arc");
        assert_eq!(
            chunk1_hits.load(Ordering::SeqCst),
            1,
            "concurrent fetches for chunk 1 must issue exactly 1 HTTP request"
        );
        assert_eq!(c1.as_slice(), &payload[CHUNK_SIZE..CHUNK_SIZE * 2]);

        // 2. Full HttpRangeMediaSource sequential read across all chunks + seek + drop cleanup.
        let mut src = HttpRangeMediaSource::open_with_initial_chunk_unchecked(
            url,
            Vec::new(),
            None,
            None,
            http,
            rt.handle().clone(),
            cancel,
            None,
        )
        .expect("open source");
        assert_eq!(src.byte_len(), Some(total_size as u64));

        let mut read_back = Vec::with_capacity(total_size);
        let mut small_buf = [0u8; 4096];
        loop {
            let n = src.read(&mut small_buf).expect("read");
            if n == 0 {
                break;
            }
            read_back.extend_from_slice(&small_buf[..n]);
        }
        assert_eq!(read_back, *payload);

        // Seek back to middle and read 128 bytes.
        let seek_pos = (CHUNK_SIZE + 500) as u64;
        assert_eq!(src.seek(SeekFrom::Start(seek_pos)).unwrap(), seek_pos);
        let mut mid = [0u8; 128];
        src.read_exact(&mut mid).unwrap();
        assert_eq!(&mid[..], &payload[seek_pos as usize..seek_pos as usize + 128]);

        let shared_ref = Arc::clone(&src.shared);
        assert!(!shared_ref.cache.lock().unwrap().chunks.is_empty());
        drop(src);
        assert!(shared_ref.dropped.load(Ordering::Acquire));
        assert!(
            shared_ref.cache.lock().unwrap().chunks.is_empty(),
            "Drop must release cached chunks immediately"
        );
    }

    #[test]
    fn open_with_initial_chunk_serves_chunk0_without_refetching() {
        use crate::audio::test_support::{MockRangeAction, MockRangeServer};
        use std::sync::atomic::AtomicUsize;

        let total_size = CHUNK_SIZE + 2048;
        let payload: Arc<Vec<u8>> = Arc::new((0..total_size).map(|i| (i % 239) as u8).collect());
        let chunk0_hits = Arc::new(AtomicUsize::new(0));
        let chunk1_hits = Arc::new(AtomicUsize::new(0));
        let c0_srv = Arc::clone(&chunk0_hits);
        let c1_srv = Arc::clone(&chunk1_hits);
        let srv = MockRangeServer::spawn(Arc::clone(&payload), move |start, _| {
            if start == 0 {
                c0_srv.fetch_add(1, Ordering::SeqCst);
            } else if start == CHUNK_SIZE {
                c1_srv.fetch_add(1, Ordering::SeqCst);
            }
            MockRangeAction::Serve206
        });

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let prewarmed = Arc::new(payload[..CHUNK_SIZE].to_vec());

        let mut src = HttpRangeMediaSource::open_with_initial_chunk_unchecked(
            srv.url(),
            Vec::new(),
            Some(total_size as u64),
            Some(prewarmed),
            http,
            rt.handle().clone(),
            cancel,
            None,
        )
        .expect("open prewarmed source");

        let mut read_back = Vec::with_capacity(total_size);
        let mut small_buf = [0u8; 8192];
        loop {
            let n = src.read(&mut small_buf).expect("read");
            if n == 0 {
                break;
            }
            read_back.extend_from_slice(&small_buf[..n]);
        }
        assert_eq!(read_back, *payload);
        assert_eq!(
            chunk0_hits.load(Ordering::SeqCst),
            0,
            "pre-warmed Chunk 0 must be served from cache with ZERO HTTP GETs"
        );
        assert_eq!(chunk1_hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn ad12_ad14_ad15_short_chunk0_star_truncation_and_poisoned_inflight_guard() {
        use crate::audio::test_support::{MockRangeAction, MockRangeServer};

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();

        // AD-12: Short prewarmed Chunk 0 (1000B) when total is 500_000B must be discarded and refetched full.
        let total_size = CHUNK_SIZE + 50_000;
        let payload: Arc<Vec<u8>> = Arc::new((0..total_size).map(|i| (i % 199) as u8).collect());
        let srv = MockRangeServer::spawn(Arc::clone(&payload), |_, _| MockRangeAction::Serve206);
        let mut src = HttpRangeMediaSource::open_with_initial_chunk_unchecked(
            srv.url(),
            Vec::new(),
            Some(total_size as u64),
            Some(Arc::new(payload[..1000].to_vec())),
            http.clone(),
            rt.handle().clone(),
            Arc::new(AtomicBool::new(false)),
            None,
        )
        .expect("open with short initial chunk must refetch full chunk 0");
        let mut read_back = Vec::new();
        src.read_to_end(&mut read_back).expect("full read");
        assert_eq!(read_back.len(), total_size, "must not hit premature EOF at 1000 bytes");
        assert_eq!(read_back, *payload);
        drop(src);
        drop(srv);

        // AD-14: 206 with `Content-Range: bytes 0-262143/*` and truncated 10B body must be rejected (never cached/poisoned).
        let trunc_srv = MockRangeServer::spawn(Arc::new(vec![0u8; 16]), |_, _| {
            let mut raw = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-{}/*\r\nConnection: close\r\n\r\n",
                CHUNK_SIZE - 1
            )
            .into_bytes();
            raw.extend_from_slice(&[0x42u8; 10]);
            MockRangeAction::CustomResponse(raw)
        });
        let trunc_res = HttpRangeMediaSource::open_with_initial_chunk_unchecked(
            trunc_srv.url(),
            Vec::new(),
            None,
            None,
            http.clone(),
            rt.handle().clone(),
            Arc::new(AtomicBool::new(false)),
            None,
        );
        assert!(
            matches!(trunc_res, Err(SourceOpenError::Network(ref m)) if m.contains("truncated")),
            "truncated bytes 0-N/* 206 must fail closed, got {:?}",
            trunc_res.err()
        );
        drop(trunc_srv);

        // AD-15: InFlightGuard::drop must remove in_flight entry even after cache Mutex is poisoned.
        let (dropped_tx, _) = watch::channel(false);
        let shared = Arc::new(SharedSource {
            url: "http://127.0.0.1:9/unused".to_string(),
            headers: Vec::new(),
            http,
            cancel: Arc::new(AtomicBool::new(false)),
            cancel_rx: None,
            dropped: AtomicBool::new(false),
            dropped_tx,
            total_len: AtomicU64::new(UNKNOWN_TOTAL_LEN),
            cache: Mutex::new(ChunkCache::new(None, 4)),
        });
        let (tx, _rx) = watch::channel(false);
        lock_unpoison(&shared.cache).in_flight.insert(7, tx.clone());
        let guard = InFlightGuard {
            shared: Arc::clone(&shared),
            chunk_index: 7,
            tx: Some(tx),
        };
        let shared_poison = Arc::clone(&shared);
        let _ = std::thread::spawn(move || {
            let _g = shared_poison.cache.lock().unwrap();
            panic!("intentional poison for AD-15 test");
        })
        .join();
        assert!(shared.cache.is_poisoned());
        drop(guard);
        assert!(
            !lock_unpoison(&shared.cache).in_flight.contains_key(&7),
            "InFlightGuard::drop must clear in_flight even when cache Mutex is poisoned"
        );
    }

    #[test]
    fn http_source_enforces_url_allowlist_content_range_bounds_oversized_206_and_seek_limits() {
        use std::io::Write as _;
        use std::net::TcpListener;

        // 1. parse_content_range rejects inverted ranges and end >= total.
        assert_eq!(parse_content_range("bytes 200-100/1000"), None);
        assert_eq!(parse_content_range("bytes 0-1000/1000"), None);
        assert_eq!(parse_content_range("bytes 0-0/0"), None);
        assert_eq!(parse_content_range("bytes 5-4/*"), None);

        // 2. chunk_byte_bounds handles u64::MAX without overflow.
        let last_valid_chunk = u64::MAX / CHUNK_SIZE as u64;
        assert_eq!(chunk_byte_bounds(u64::MAX, None), None);
        assert_eq!(chunk_byte_bounds(last_valid_chunk + 1, None), None);
        assert_eq!(
            chunk_byte_bounds(last_valid_chunk, None),
            Some((last_valid_chunk * CHUNK_SIZE as u64, u64::MAX))
        );
        assert_eq!(chunk_byte_bounds(0, Some(100)), Some((0, 99)));

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();

        // 3. Public open() rejects loopback/http/non-googlevideo URLs upfront.
        let disallowed = HttpRangeMediaSource::open(
            "http://127.0.0.1:9/ssrf".to_string(),
            Vec::new(),
            None,
            http.clone(),
            rt.handle().clone(),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(matches!(disallowed, Err(SourceOpenError::Network(_))));

        // 4. Oversized 206 body (> CHUNK_SIZE) and mismatched Content-Range start both fail closed.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let srv = std::thread::spawn(move || {
            // Request 1: oversized 206 (sends CHUNK_SIZE + 1024 bytes without Content-Length).
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0u8; 1024];
                let _ = stream.read(&mut req_buf);
                let hdr = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-{}/{}\r\nConnection: close\r\n\r\n",
                    CHUNK_SIZE - 1,
                    CHUNK_SIZE * 4
                );
                let _ = stream.write_all(hdr.as_bytes());
                let oversized = vec![0xABu8; CHUNK_SIZE + 1024];
                let _ = stream.write_all(&oversized);
                let _ = stream.flush();
            }
            // Request 2: mismatched Content-Range start (requested 0, server returns start=100).
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0u8; 1024];
                let _ = stream.read(&mut req_buf);
                let hdr = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 100-199/1000\r\nContent-Length: 100\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(&[0u8; 100]);
                let _ = stream.flush();
            }
        });

        let oversized_res = HttpRangeMediaSource::open_with_initial_chunk_unchecked(
            format!("http://{addr}/oversized"),
            Vec::new(),
            None,
            None,
            http.clone(),
            rt.handle().clone(),
            Arc::new(AtomicBool::new(false)),
            None,
        );
        assert!(
            matches!(oversized_res, Err(SourceOpenError::Network(ref m)) if m.contains("oversized")),
            "oversized 206 must abort immediately"
        );

        let mismatched_res = HttpRangeMediaSource::open_with_initial_chunk_unchecked(
            format!("http://{addr}/mismatch"),
            Vec::new(),
            None,
            None,
            http.clone(),
            rt.handle().clone(),
            Arc::new(AtomicBool::new(false)),
            None,
        );
        assert!(
            matches!(mismatched_res, Err(SourceOpenError::Network(ref m)) if m.contains("mismatched")),
            "mismatched 206 Content-Range start must be rejected"
        );
        let _ = srv.join();

        // 5. Seek rejects both negative offsets and targets overflowing u64::MAX.
        let mut src = HttpRangeMediaSource::open_with_initial_chunk_unchecked(
            "https://rr1.googlevideo.com/videoplayback".to_string(),
            Vec::new(),
            Some(1024),
            Some(Arc::new(vec![0u8; 1024])),
            http,
            rt.handle().clone(),
            Arc::new(AtomicBool::new(false)),
            None,
        )
        .unwrap();
        assert_eq!(
            src.seek(SeekFrom::Current(-1)).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(src.seek(SeekFrom::Start(u64::MAX)).unwrap(), u64::MAX);
        assert_eq!(
            src.seek(SeekFrom::Current(1)).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
}
