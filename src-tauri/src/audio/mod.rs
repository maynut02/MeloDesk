pub mod airplay;
pub mod cipher;
mod engine;
pub mod eq;
mod http_source;
mod opus_decoder;
mod resolver;
pub(crate) mod smtc;
mod tracking;

use reqwest::header::{HeaderName, HeaderValue};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, WaitTimeoutResult};
use std::time::Duration;

#[cfg(test)]
pub(crate) mod prop_bridge {
    pub(crate) use super::cipher::prop_bridge as cipher;
    pub(crate) use super::engine::prop_bridge as engine;
    pub(crate) use super::eq::prop_bridge as eq;
    pub(crate) use super::http_source::prop_bridge as http_source;
    pub(crate) use super::opus_decoder::prop_bridge as opus;
    pub(crate) use super::resolver::prop_bridge as resolver;
    pub(crate) use super::tracking::is_allowed_tracking_url;
    pub(crate) use super::tracking::prop_bridge as tracking;
}

pub use airplay::{AirPlayState, MAX_AIRPLAY_LATENCY_MS, MIN_AIRPLAY_LATENCY_MS};
pub use engine::{AudioEngineCallbacks, NativeAudioEngine};

/// Races `fut` against an external `AtomicBool` cancellation flag without busy-spinning.
pub(crate) async fn race_with_cancel<F, T>(fut: F, cancel: &AtomicBool) -> Option<T>
where
    F: std::future::Future<Output = T>,
{
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    tokio::pin!(fut);
    let period = Duration::from_millis(40);
    let mut interval = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            res = &mut fut => return Some(res),
            _ = interval.tick() => {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
            }
        }
    }
}

/// Resolves once `cancel` becomes `true`, polling at 40 ms intervals (hoisted once per HTTP
/// transfer instead of creating a new timer per `resp.chunk()` call).
pub(crate) async fn wait_atomic_cancel(cancel: &AtomicBool) {
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    let period = Duration::from_millis(40);
    let mut interval = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        interval.tick().await;
        if cancel.load(Ordering::Relaxed) {
            return;
        }
    }
}

#[derive(Debug)]
pub(crate) enum StreamBodyError {
    Cancelled,
    TooLarge,
    Network(reqwest::Error),
}

/// Streams a `reqwest::Response` into `buf` up to `max_bytes`, hoisting `cancel_fut` once across
/// the entire body transfer (zero per-chunk timer allocations).
pub(crate) async fn read_response_into_bounded(
    mut resp: reqwest::Response,
    buf: &mut Vec<u8>,
    max_bytes: usize,
    cancel_fut: impl std::future::Future<Output = ()>,
) -> Result<(), StreamBodyError> {
    tokio::pin!(cancel_fut);
    tokio::select! {
        biased;
        res = async {
            while let Some(piece) = resp.chunk().await.map_err(StreamBodyError::Network)? {
                if buf.len().saturating_add(piece.len()) > max_bytes {
                    return Err(StreamBodyError::TooLarge);
                }
                buf.extend_from_slice(&piece);
            }
            Ok(())
        } => res,
        _ = &mut cancel_fut => Err(StreamBodyError::Cancelled),
    }
}

/// Parses caller-supplied HTTP headers for stream/probe requests, stripping hop-by-hop
/// `Range` and `Accept-Encoding` headers controlled by our range fetcher.
pub(crate) fn parse_probe_headers(headers: &[(String, String)]) -> Vec<(HeaderName, HeaderValue)> {
    let mut parsed = Vec::with_capacity(headers.len());
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("range") || k.eq_ignore_ascii_case("accept-encoding") {
            continue;
        }
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            parsed.push((name, val));
        }
    }
    parsed
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::io::{self, Read as _, Write as _};
    use std::net::{SocketAddr, TcpListener};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    /// Outcome returned by a `MockRangeServer` request hook for a parsed `(start, end)` range.
    pub(crate) enum MockRangeAction {
        Serve206,
        Forbidden403,
        CustomResponse(Vec<u8>),
    }

    /// Reusable loopback HTTP/1.1 206 Range mock server shared across `http_source` and `resolver` tests.
    pub(crate) struct MockRangeServer {
        pub(crate) addr: SocketAddr,
        stop: Arc<AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl MockRangeServer {
        pub(crate) fn spawn<F>(payload: Arc<Vec<u8>>, on_range: F) -> Self
        where
            F: Fn(usize, usize) -> MockRangeAction + Send + Sync + 'static,
        {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
            listener.set_nonblocking(true).unwrap();
            let addr = listener.local_addr().unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_srv = Arc::clone(&stop);
            let on_range = Arc::new(on_range);
            let handle = std::thread::spawn(move || {
                while !stop_srv.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let data = Arc::clone(&payload);
                            let hook = Arc::clone(&on_range);
                            std::thread::spawn(move || {
                                let mut req_buf = [0u8; 2048];
                                let n = stream.read(&mut req_buf).unwrap_or(0);
                                let req_str = String::from_utf8_lossy(&req_buf[..n]);
                                let mut start = 0usize;
                                let mut end = data.len().saturating_sub(1);
                                for line in req_str.lines() {
                                    if let Some(val) = line
                                        .strip_prefix("range: bytes=")
                                        .or_else(|| line.strip_prefix("Range: bytes="))
                                    {
                                        if let Some((s, e)) = val.trim().split_once('-') {
                                            start = s.parse().unwrap_or(0);
                                            end = e
                                                .parse()
                                                .unwrap_or(data.len().saturating_sub(1))
                                                .min(data.len().saturating_sub(1));
                                        }
                                    }
                                }
                                match hook(start, end) {
                                    MockRangeAction::Serve206 => {
                                        let slice = &data[start..=end];
                                        let header = format!(
                                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                            data.len(),
                                            slice.len()
                                        );
                                        let _ = stream.write_all(header.as_bytes());
                                        let _ = stream.write_all(slice);
                                    }
                                    MockRangeAction::Forbidden403 => {
                                        let _ = stream.write_all(
                                            b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                        );
                                    }
                                    MockRangeAction::CustomResponse(raw) => {
                                        let _ = stream.write_all(&raw);
                                    }
                                }
                                let _ = stream.flush();
                            });
                        }
                        Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                addr,
                stop,
                handle: Some(handle),
            }
        }

        pub(crate) fn url(&self) -> String {
            format!("http://{}/stream", self.addr)
        }
    }

    impl Drop for MockRangeServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }
}

#[inline]
pub(crate) fn lock_unpoison<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

#[inline]
pub(crate) fn wait_timeout_unpoison<'a, T>(
    cv: &Condvar,
    guard: MutexGuard<'a, T>,
    dur: Duration,
) -> (MutexGuard<'a, T>, WaitTimeoutResult) {
    cv.wait_timeout(guard, dur).unwrap_or_else(|e| e.into_inner())
}

/// Overwrites sensitive byte buffers with zeroes using volatile writes and a full compiler fence
/// so the compiler cannot optimize away clearing cryptographic key material or credentials.
#[inline(never)]
pub(crate) fn zeroize_bytes(buf: &mut [u8]) {
    for byte in buf.iter_mut() {
        // SAFETY: `byte` is a valid, aligned, exclusively borrowed `&mut u8`.
        unsafe {
            std::ptr::write_volatile(byte, 0);
        }
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// Constant-time byte-slice comparison for proofs and authentication tokens.
#[inline(never)]
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

/// Validates that `url` uses `https://` on default port 443 with no userinfo and a DNS hostname
/// (rejecting IPv4/IPv6 literals including loopback, private, and link-local addresses).
pub(crate) fn normalize_https_domain_host(url: &url::Url) -> Option<String> {
    if url.scheme() != "https" {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    if url.port_or_known_default() != Some(443) {
        return None;
    }
    match url.host()? {
        url::Host::Domain(host) if !host.is_empty() && !host.ends_with('.') => {
            Some(host.to_ascii_lowercase())
        }
        _ => None,
    }
}

/// Returns `true` iff `host_lower` is a strict subdomain of `suffix` (e.g. `rr1.googlevideo.com`
/// for `"googlevideo.com"`), rejecting bare apex domains, leading/trailing dots, and empty labels.
pub(crate) fn is_strict_subdomain(host_lower: &str, suffix: &str) -> bool {
    let Some(prefix) = host_lower.strip_suffix(suffix) else {
        return false;
    };
    let Some(prefix) = prefix.strip_suffix('.') else {
        return false;
    };
    !prefix.is_empty()
        && !prefix.starts_with('.')
        && !prefix.ends_with('.')
        && !prefix.contains("..")
}

/// Returns `true` iff `host_lower` equals `domain` or is a strict subdomain of `domain`.
pub(crate) fn is_same_or_subdomain(host_lower: &str, domain: &str) -> bool {
    host_lower == domain || is_strict_subdomain(host_lower, domain)
}

/// Strict allowlist for YouTube/YouTube Music audio stream URLs (`https://*.googlevideo.com`).
pub(crate) fn is_allowed_stream_url(raw: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw) else {
        return false;
    };
    let Some(host) = normalize_https_domain_host(&parsed) else {
        return false;
    };
    is_strict_subdomain(&host, "googlevideo.com")
}

/// Returns the app-private local data directory (`%LOCALAPPDATA%\MeloDesk`, falling back to
/// `%APPDATA%\MeloDesk` — never the shared system `%TEMP%` directory).
pub(crate) fn app_local_data_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        for var in ["LOCALAPPDATA", "APPDATA"] {
            if let Some(base) = std::env::var_os(var) {
                if !base.is_empty() {
                    return Some(PathBuf::from(base).join("MeloDesk"));
                }
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME") {
            if !xdg.is_empty() {
                return Some(PathBuf::from(xdg).join("MeloDesk"));
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            if !home.is_empty() {
                return Some(PathBuf::from(home).join(".local").join("share").join("MeloDesk"));
            }
        }
        None
    }
}
