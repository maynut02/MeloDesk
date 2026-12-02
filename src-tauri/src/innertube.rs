use crate::account::{extract_sapisid_str, AccountManager};
use crate::error::{AppError, AppResult, NEED_ACCOUNT};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{watch, Mutex};

const DEFAULT_YTMUSIC_VERSION: &str = "1.20260501.01.00";
const DEFAULT_WEB_VERSION: &str = "2.20260501.01.00";
const DESKTOP_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36";
const NEXT_CACHE_TTL: Duration = Duration::from_secs(10);
const NEXT_CACHE_MAX: usize = 16;
const MAX_INNERTUBE_BYTES: usize = 8 * 1024 * 1024;

fn is_trusted_cookie_origin(url: &url::Url) -> bool {
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "youtube.com"
        || host.ends_with(".youtube.com")
        || host == "google.com"
        || host.ends_with(".google.com")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClientKind {
    YtMusic,
    Web,
}

#[derive(Debug, Clone)]
struct SessionContext {
    sapisid: String,
    session_id: u64,
    ytmusic_version: String,
    visitor_data: Option<String>,
    session_index: String,
    delegated_session_id: Option<String>,
}

struct NextCacheEntry {
    at: Instant,
    data: Arc<Value>,
}

struct NextCacheState {
    session_id: u64,
    entries: HashMap<String, NextCacheEntry>,
    in_flight: HashMap<String, watch::Sender<bool>>,
}

impl NextCacheState {
    fn new() -> Self {
        Self {
            session_id: 0,
            entries: HashMap::new(),
            in_flight: HashMap::new(),
        }
    }

    fn reset_for_session(&mut self, sid: u64) {
        self.session_id = sid;
        self.entries.clear();
        for (_, tx) in self.in_flight.drain() {
            let _ = tx.send(true);
        }
    }
}

struct NextInFlightGuard<'a> {
    cache: &'a StdMutex<NextCacheState>,
    session_id: u64,
    key: String,
    tx: Option<watch::Sender<bool>>,
}

impl Drop for NextInFlightGuard<'_> {
    fn drop(&mut self) {
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if guard.session_id == self.session_id {
            guard.in_flight.remove(&self.key);
        }
        drop(guard);
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(true);
        }
    }
}

pub struct InnerTube {
    http: reqwest::Client,
    account: AccountManager,
    state: RwLock<Option<Arc<SessionContext>>>,
    bootstrap_lock: Mutex<()>,
    bootstrap_epoch: AtomicU64,
    next_session_id: AtomicU64,
    next_cache: StdMutex<NextCacheState>,
}

impl InnerTube {
    pub fn new(http: reqwest::Client, account: AccountManager) -> Self {
        Self {
            http,
            account,
            state: RwLock::new(None),
            bootstrap_lock: Mutex::new(()),
            bootstrap_epoch: AtomicU64::new(0),
            next_session_id: AtomicU64::new(1),
            next_cache: StdMutex::new(NextCacheState::new()),
        }
    }

    pub(crate) fn http(&self) -> &reqwest::Client {
        &self.http
    }

    pub(crate) async fn reset(&self) {
        self.bootstrap_epoch.fetch_add(1, Ordering::SeqCst);
        {
            let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
            *guard = None;
        }
        {
            let mut cache = self.next_cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.reset_for_session(0);
        }
    }

    pub(crate) fn is_logged_in(&self) -> bool {
        self.account.is_connected()
    }

    pub(crate) fn require_account(&self) -> AppResult<()> {
        if !self.is_logged_in() {
            return Err(AppError::user(NEED_ACCOUNT));
        }
        Ok(())
    }

    async fn get_context(&self) -> Arc<SessionContext> {
        let cookie = self.account.read_cookie_arc();
        self.get_context_for_cookie(&cookie).await
    }

    async fn get_context_for_cookie(&self, cookie: &str) -> Arc<SessionContext> {
        let current_sapisid = extract_sapisid_str(cookie).unwrap_or("");
        {
            let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
            if let Some(ctx) = guard.as_ref() {
                if ctx.sapisid == current_sapisid {
                    return Arc::clone(ctx);
                }
            }
        }

        // Serialize cold-start / session-change ytcfg bootstrap so concurrent startup calls
        // share a single GET https://music.youtube.com/ instead of thundering-herd fetching.
        let _bootstrap_guard = self.bootstrap_lock.lock().await;
        let fresh_cookie = self.account.read_cookie_arc();
        let fresh_sapisid = extract_sapisid_str(&fresh_cookie).unwrap_or("");
        {
            let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
            if let Some(ctx) = guard.as_ref() {
                if ctx.sapisid == fresh_sapisid {
                    return Arc::clone(ctx);
                }
            }
        }

        let epoch = self.bootstrap_epoch.load(Ordering::SeqCst);
        let bootstrapped = self.bootstrap_ytcfg(&fresh_cookie).await;
        let session_id = self.next_session_id.fetch_add(1, Ordering::SeqCst);
        let ctx = Arc::new(SessionContext {
            sapisid: fresh_sapisid.to_string(),
            session_id,
            ytmusic_version: bootstrapped
                .ytmusic_version
                .unwrap_or_else(|| DEFAULT_YTMUSIC_VERSION.to_string()),
            visitor_data: bootstrapped.visitor_data,
            session_index: bootstrapped.session_index.unwrap_or_else(|| "0".to_string()),
            delegated_session_id: bootstrapped.delegated_session_id,
        });

        if self.bootstrap_epoch.load(Ordering::SeqCst) == epoch {
            let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
            *guard = Some(Arc::clone(&ctx));
        }
        ctx
    }

    pub(crate) async fn session_id(&self) -> u64 {
        self.get_context().await.session_id
    }

    /// Executes `POST /youtubei/v1/next` (`YtMusic`) for `{ "videoId": video_id }` with
    /// single-flight coalescing and a short session-scoped TTL so simultaneous track-load
    /// callers (`track_info`, `music_lyrics`, `up_next`, `related`) share one network call.
    pub(crate) async fn execute_next_video(&self, video_id: &str) -> AppResult<Arc<Value>> {
        enum NextAction {
            Hit(Arc<Value>),
            Wait(watch::Receiver<bool>),
            Lead(watch::Sender<bool>),
        }

        let sid = self.session_id().await;
        loop {
            let action = {
                let mut guard = self.next_cache.lock().unwrap_or_else(|e| e.into_inner());
                if guard.session_id != sid {
                    guard.reset_for_session(sid);
                }
                let cached = match guard.entries.get(video_id) {
                    Some(entry) if entry.at.elapsed() < NEXT_CACHE_TTL => {
                        Some(Arc::clone(&entry.data))
                    }
                    Some(_) => {
                        guard.entries.remove(video_id);
                        None
                    }
                    None => None,
                };
                if let Some(val) = cached {
                    NextAction::Hit(val)
                } else if let Some(tx) = guard.in_flight.get(video_id) {
                    NextAction::Wait(tx.subscribe())
                } else {
                    let (tx, _rx) = watch::channel(false);
                    guard.in_flight.insert(video_id.to_string(), tx.clone());
                    NextAction::Lead(tx)
                }
            };

            match action {
                NextAction::Hit(val) => return Ok(val),
                NextAction::Wait(mut rx) => {
                    let _ = rx.changed().await;
                }
                NextAction::Lead(tx) => {
                    return self.load_next_video_leader(sid, video_id, tx).await;
                }
            }
        }
    }

    async fn load_next_video_leader(
        &self,
        sid: u64,
        video_id: &str,
        tx: watch::Sender<bool>,
    ) -> AppResult<Arc<Value>> {
        let _guard = NextInFlightGuard {
            cache: &self.next_cache,
            session_id: sid,
            key: video_id.to_string(),
            tx: Some(tx),
        };

        let data = self
            .execute(ClientKind::YtMusic, "/next", json!({ "videoId": video_id }))
            .await?;
        let arc = Arc::new(data);

        let mut guard = self.next_cache.lock().unwrap_or_else(|e| e.into_inner());
        if guard.session_id == sid {
            let now = Instant::now();
            if guard.entries.len() >= NEXT_CACHE_MAX {
                guard
                    .entries
                    .retain(|_, v| now.duration_since(v.at) < NEXT_CACHE_TTL);
                if guard.entries.len() >= NEXT_CACHE_MAX {
                    if let Some(oldest_key) = guard
                        .entries
                        .iter()
                        .min_by_key(|(_, v)| v.at)
                        .map(|(k, _)| k.clone())
                    {
                        guard.entries.remove(&oldest_key);
                    }
                }
            }
            guard.entries.insert(
                video_id.to_string(),
                NextCacheEntry {
                    at: now,
                    data: Arc::clone(&arc),
                },
            );
        }
        Ok(arc)
    }

    async fn bootstrap_ytcfg(&self, cookie: &str) -> BootstrappedCfg {
        let mut req = self
            .http
            .get("https://music.youtube.com/")
            .header("User-Agent", DESKTOP_UA)
            .header("Accept-Language", "ko-KR,ko;q=0.9,en-US;q=0.8,en;q=0.7");
        if !cookie.is_empty() {
            req = req.header("Cookie", cookie);
        }
        let Ok(resp) = req.send().await else {
            return BootstrappedCfg::default();
        };
        if is_trusted_cookie_origin(resp.url()) {
            self.account.merge_set_cookies(
                resp.headers()
                    .get_all(reqwest::header::SET_COOKIE)
                    .iter()
                    .filter_map(|v| v.to_str().ok()),
            );
        }
        let Ok(bytes) = crate::read_bounded_bytes(resp, MAX_INNERTUBE_BYTES).await else {
            return BootstrappedCfg::default();
        };
        let html = String::from_utf8_lossy(&bytes);
        parse_ytcfg(&html)
    }

    pub(crate) async fn execute(
        &self,
        client: ClientKind,
        endpoint: &str,
        mut payload: Value,
    ) -> AppResult<Value> {
        let cookie = self.account.read_cookie_arc();
        let ctx = self.get_context_for_cookie(&cookie).await;

        let (origin, referer, base_url, client_name_id, client_name, client_version) = match client {
            ClientKind::YtMusic => (
                "https://music.youtube.com",
                "https://music.youtube.com/",
                "https://music.youtube.com/youtubei/v1",
                "67",
                "WEB_REMIX",
                ctx.ytmusic_version.as_str(),
            ),
            ClientKind::Web => (
                "https://www.youtube.com",
                "https://www.youtube.com/",
                "https://www.youtube.com/youtubei/v1",
                "1",
                "WEB",
                DEFAULT_WEB_VERSION,
            ),
        };

        let mut client_obj = json!({
            "clientName": client_name,
            "clientVersion": client_version,
            "hl": "ko",
            "gl": "KR",
            "utcOffsetMinutes": 540
        });
        if let Some(ref vd) = ctx.visitor_data {
            client_obj["visitorData"] = Value::String(vd.clone());
        }

        if let Some(obj) = payload.as_object_mut() {
            obj.insert(
                "context".to_string(),
                json!({
                    "client": client_obj,
                    "user": { "lockedSafetyMode": false }
                }),
            );
        }

        let clean_ep: Cow<'_, str> = if endpoint.starts_with('/') {
            Cow::Borrowed(endpoint)
        } else {
            Cow::Owned(format!("/{endpoint}"))
        };
        let url = format!("{base_url}{clean_ep}?prettyPrint=false");

        let mut req = self
            .http
            .post(&url)
            .header("User-Agent", DESKTOP_UA)
            .header("Content-Type", "application/json")
            .header("Accept", "*/*")
            .header("Accept-Language", "ko-KR,ko;q=0.9,en-US;q=0.8,en;q=0.7")
            .header("Origin", origin)
            .header("Referer", referer)
            .header("X-Origin", origin)
            .header("X-YouTube-Client-Name", client_name_id)
            .header("X-YouTube-Client-Version", client_version)
            .header(
                "X-YouTube-Bootstrap-Logged-In",
                if cookie.is_empty() { "false" } else { "true" },
            );

        if let Some(ref vd) = ctx.visitor_data {
            req = req.header("X-Goog-Visitor-Id", vd);
        }

        if !cookie.is_empty() {
            req = req
                .header("Cookie", cookie.as_ref())
                .header("X-Goog-AuthUser", &ctx.session_index);
            if let Some(ref page_id) = ctx.delegated_session_id {
                req = req.header("X-Goog-PageId", page_id);
            }
            if let Some(auth) = build_sapisid_auth_header(&cookie, origin) {
                req = req.header("Authorization", auth);
            }
        }

        let resp = req.json(&payload).send().await?;
        if is_trusted_cookie_origin(resp.url()) {
            self.account.merge_set_cookies(
                resp.headers()
                    .get_all(reqwest::header::SET_COOKIE)
                    .iter()
                    .filter_map(|v| v.to_str().ok()),
            );
        }

        let status = resp.status();
        let bytes = crate::read_bounded_bytes(resp, MAX_INNERTUBE_BYTES)
            .await
            .map_err(AppError::internal)?;
        if !status.is_success() {
            let text = String::from_utf8_lossy(&bytes);
            return Err(AppError::internal(format!(
                "InnerTube {clean_ep} HTTP {}: {}",
                status.as_u16(),
                truncate_utf8(&text, 300)
            )));
        }
        let parsed: Value = serde_json::from_slice(&bytes)?;
        Ok(parsed)
    }

    pub(crate) async fn execute_status(
        &self,
        client: ClientKind,
        endpoint: &str,
        payload: Value,
    ) -> (bool, Value) {
        match self.execute(client, endpoint, payload).await {
            Ok(data) => (true, data),
            Err(_) => (false, Value::Null),
        }
    }

    pub(crate) async fn fetch_google_account_info(&self) -> (Option<String>, Option<String>) {
        if !self.is_logged_in() {
            return (None, None);
        }
        let Ok(data) = self
            .execute(ClientKind::YtMusic, "/account/accounts_list", json!({}))
            .await
        else {
            return (None, None);
        };
        parse_google_account_info(&data)
    }
}

fn clean_account_field(raw: &str, max_chars: usize) -> Option<String> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let out: String = trimmed.chars().take(max_chars).collect();
    if out.is_empty() { None } else { Some(out) }
}

fn clean_account_email(raw: &str) -> Option<String> {
    let candidate = clean_account_field(raw, 254)?;
    let (local, domain) = candidate.split_once('@')?;
    if local.is_empty()
        || domain.is_empty()
        || !domain.contains('.')
        || candidate.chars().any(char::is_whitespace)
    {
        return None;
    }
    Some(candidate)
}

pub(crate) fn parse_google_account_info(data: &Value) -> (Option<String>, Option<String>) {
    if let Some(hdr) = find_first(data, "googleAccountHeaderRenderer") {
        let email = clean_account_email(&runs_text_cow(hdr.get("email")));
        let name = clean_account_field(&runs_text_cow(hdr.get("name")), 120);
        if email.is_some() || name.is_some() {
            return (email, name);
        }
    }
    if let Some(hdr) = find_first(data, "activeAccountHeaderRenderer") {
        let email = clean_account_email(&runs_text_cow(hdr.get("email")));
        let name = clean_account_field(&runs_text_cow(hdr.get("accountName")), 120);
        if email.is_some() || name.is_some() {
            return (email, name);
        }
    }
    (None, None)
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn format_u64_stack(mut n: u64, buf: &mut [u8; 20]) -> &str {
    let mut pos = buf.len();
    loop {
        pos -= 1;
        buf[pos] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    // SAFETY: buf[pos..] contains only ASCII digits '0'..='9'.
    std::str::from_utf8(&buf[pos..]).unwrap()
}

fn append_sapisid_hash(out: &mut String, scheme: &str, ts_str: &str, token: &str, origin: &str) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    if !out.is_empty() {
        out.push(' ');
    }
    out.push_str(scheme);
    out.push(' ');
    out.push_str(ts_str);
    out.push('_');

    let mut hasher = Sha1::new();
    hasher.update(ts_str.as_bytes());
    hasher.update(b" ");
    hasher.update(token.as_bytes());
    hasher.update(b" ");
    hasher.update(origin.as_bytes());
    let digest = hasher.finalize();
    let mut hex_buf = [0u8; 40];
    for (i, &b) in digest.as_slice().iter().enumerate() {
        hex_buf[i * 2] = HEX[(b >> 4) as usize];
        hex_buf[i * 2 + 1] = HEX[(b & 0x0f) as usize];
    }
    // SAFETY: hex_buf contains only ASCII hex digits '0'..='9' and 'a'..='f'.
    out.push_str(std::str::from_utf8(&hex_buf).unwrap());
}

fn build_sapisid_auth_header(cookie: &str, origin: &str) -> Option<String> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs();
    let mut sapisid: Option<&str> = None;
    let mut p1: Option<&str> = None;
    let mut p3: Option<&str> = None;
    for part in cookie.split(';') {
        let trimmed = part.trim();
        if let Some((name, val)) = trimmed.split_once('=') {
            if val.is_empty() {
                continue;
            }
            match name {
                "SAPISID" if sapisid.is_none() => sapisid = Some(val),
                "__Secure-1PAPISID" if p1.is_none() => p1 = Some(val),
                "__Secure-3PAPISID" if p3.is_none() => p3 = Some(val),
                _ => {}
            }
            if sapisid.is_some() && p1.is_some() && p3.is_some() {
                break;
            }
        }
    }
    if sapisid.is_none() && p1.is_none() && p3.is_none() {
        return None;
    }

    let mut ts_buf = [0u8; 20];
    let ts_str = format_u64_stack(ts, &mut ts_buf);
    let count = usize::from(sapisid.is_some()) + usize::from(p1.is_some()) + usize::from(p3.is_some());
    let mut out = String::with_capacity(count * (14 + ts_str.len() + 1 + 40 + 1));

    if let Some(tok) = sapisid {
        append_sapisid_hash(&mut out, "SAPISIDHASH", ts_str, tok, origin);
    }
    if let Some(tok) = p1 {
        append_sapisid_hash(&mut out, "SAPISID1PHASH", ts_str, tok, origin);
    }
    if let Some(tok) = p3 {
        append_sapisid_hash(&mut out, "SAPISID3PHASH", ts_str, tok, origin);
    }
    Some(out)
}

#[derive(Default)]
struct BootstrappedCfg {
    ytmusic_version: Option<String>,
    visitor_data: Option<String>,
    session_index: Option<String>,
    delegated_session_id: Option<String>,
}

/// Zero-regex extractor matching `"KEY"\s*:\s*"([^"]+)"` inside `ytcfg.set(...)` HTML.
fn extract_ytcfg_str(html: &str, quoted_key: &str) -> Option<String> {
    let mut rest = html;
    while let Some(pos) = rest.find(quoted_key) {
        rest = &rest[pos + quoted_key.len()..];
        let Some(after_colon) = rest.trim_start().strip_prefix(':') else {
            continue;
        };
        let Some(after_quote) = after_colon.trim_start().strip_prefix('"') else {
            continue;
        };
        let end_quote = after_quote.find('"')?;
        if end_quote > 0 {
            return Some(after_quote[..end_quote].to_string());
        }
    }
    None
}

fn parse_ytcfg(html: &str) -> BootstrappedCfg {
    BootstrappedCfg {
        ytmusic_version: extract_ytcfg_str(html, "\"INNERTUBE_CLIENT_VERSION\""),
        visitor_data: extract_ytcfg_str(html, "\"VISITOR_DATA\""),
        session_index: extract_ytcfg_str(html, "\"SESSION_INDEX\""),
        delegated_session_id: extract_ytcfg_str(html, "\"DELEGATED_SESSION_ID\""),
    }
}

/// JSON helper utilities shared across InnerTube parsers.
pub(crate) fn runs_text_cow(val: Option<&Value>) -> Cow<'_, str> {
    let Some(v) = val else {
        return Cow::Borrowed("");
    };
    if let Some(simple) = v.get("simpleText").and_then(Value::as_str) {
        return Cow::Borrowed(simple);
    }
    let Some(runs) = v.get("runs").and_then(Value::as_array) else {
        return Cow::Borrowed("");
    };
    if runs.is_empty() {
        return Cow::Borrowed("");
    }
    if runs.len() == 1 {
        return Cow::Borrowed(runs[0].get("text").and_then(Value::as_str).unwrap_or(""));
    }
    let cap: usize = runs
        .iter()
        .filter_map(|r| r.get("text").and_then(Value::as_str))
        .map(str::len)
        .sum();
    let mut out = String::with_capacity(cap);
    for run in runs {
        if let Some(t) = run.get("text").and_then(Value::as_str) {
            out.push_str(t);
        }
    }
    Cow::Owned(out)
}

pub(crate) fn runs_text(val: Option<&Value>) -> String {
    runs_text_cow(val).into_owned()
}

pub(crate) fn subtitle_text(val: Option<&Value>) -> String {
    let text = runs_text_cow(val);
    if text.contains(" • ") {
        text.replace(" • ", " · ")
    } else {
        text.into_owned()
    }
}

pub(crate) fn browse_page_type(endpoint: &Value) -> Option<&str> {
    endpoint
        .get("browseEndpointContextSupportedConfigs")?
        .get("browseEndpointContextMusicConfig")?
        .get("pageType")?
        .as_str()
}

pub(crate) fn renderer_continuation(node: &Value) -> Option<String> {
    node.get("continuations")?
        .as_array()?
        .first()?
        .get("nextContinuationData")?
        .get("continuation")?
        .as_str()
        .map(str::to_string)
}

pub(crate) fn find_all<'a>(node: &'a Value, key: &str, into: &mut Vec<&'a Value>) {
    match node {
        Value::Array(arr) => {
            for child in arr {
                find_all(child, key, into);
            }
        }
        Value::Object(map) => {
            for (k, child) in map {
                if k == key {
                    into.push(child);
                } else {
                    find_all(child, key, into);
                }
            }
        }
        _ => {}
    }
}

pub(crate) fn find_first<'a>(node: &'a Value, key: &str) -> Option<&'a Value> {
    match node {
        Value::Array(arr) => {
            for child in arr {
                if let Some(found) = find_first(child, key) {
                    return Some(found);
                }
            }
            None
        }
        Value::Object(map) => {
            for (k, child) in map {
                if k == key {
                    return Some(child);
                }
                if let Some(found) = find_first(child, key) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

pub(crate) fn find_first_matching<'a, F>(node: &'a Value, key: &str, pred: &F) -> Option<&'a Value>
where
    F: Fn(&'a Value) -> bool,
{
    match node {
        Value::Array(arr) => {
            for child in arr {
                if let Some(found) = find_first_matching(child, key, pred) {
                    return Some(found);
                }
            }
            None
        }
        Value::Object(map) => {
            for (k, child) in map {
                if k == key && pred(child) {
                    return Some(child);
                }
                if let Some(found) = find_first_matching(child, key, pred) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

fn continuation_token_from_endpoint(endpoint: &Value) -> Option<String> {
    if let Some(tok) = endpoint
        .pointer("/continuationCommand/token")
        .or_else(|| endpoint.pointer("/innertubeCommand/continuationCommand/token"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return Some(tok.to_string());
    }
    if let Some(commands) = endpoint
        .pointer("/commandExecutorCommand/commands")
        .and_then(Value::as_array)
    {
        for cmd in commands {
            if let Some(tok) = continuation_token_from_endpoint(cmd) {
                return Some(tok);
            }
        }
    }
    None
}

/// Extracts a continuation token from a renderer items list, including
/// `commandExecutorCommand.commands` wrappers used on YouTube WEB playlists (>100 tracks).
pub(crate) fn continuation_token_from_items(items: &[Value]) -> Option<String> {
    items.iter().rev().find_map(|item| {
        let endpoint = item
            .get("continuationItemRenderer")?
            .get("continuationEndpoint")?;
        continuation_token_from_endpoint(endpoint)
    })
}

pub(crate) fn parse_duration_seconds(text: &str) -> Option<u64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = trimmed.split(':');
    let p0: u64 = parts.next()?.parse().ok()?;
    let p1: u64 = parts.next()?.parse().ok()?;
    let total = match parts.next() {
        None => p0.checked_mul(60)?.checked_add(p1)?,
        Some(s2) => {
            if parts.next().is_some() {
                return None;
            }
            let p2: u64 = s2.parse().ok()?;
            p0.checked_mul(60)?
                .checked_add(p1)?
                .checked_mul(60)?
                .checked_add(p2)?
        }
    };
    if total > 0 { Some(total) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sapisid_hash_matches_spec() {
        let cookie = "SAPISID=test_sapisid; __Secure-1PAPISID=test_1p";
        let auth = build_sapisid_auth_header(cookie, "https://music.youtube.com").unwrap();
        assert!(auth.contains("SAPISIDHASH "));
        assert!(auth.contains("SAPISID1PHASH "));
        assert!(!auth.contains("SAPISID3PHASH"));
    }

    #[test]
    fn parses_duration_strings() {
        assert_eq!(parse_duration_seconds("3:45"), Some(225));
        assert_eq!(parse_duration_seconds("1:02:03"), Some(3723));
        assert_eq!(parse_duration_seconds("0:00"), None);
        assert_eq!(parse_duration_seconds("abc"), None);
        assert_eq!(parse_duration_seconds("45"), None);
        assert_eq!(parse_duration_seconds("1:02:03:04"), None);
    }

    #[test]
    fn sapisid_hash_matches_reference_sha1_hex() {
        let mut out = String::new();
        append_sapisid_hash(
            &mut out,
            "SAPISIDHASH",
            "1700000000",
            "tok_abc/123",
            "https://music.youtube.com",
        );
        let mut hasher = Sha1::new();
        hasher.update(b"1700000000 tok_abc/123 https://music.youtube.com");
        let expected = format!("SAPISIDHASH 1700000000_{}", hex::encode(hasher.finalize()));
        assert_eq!(out, expected);
    }

    #[test]
    fn truncate_utf8_never_splits_multibyte_korean_chars() {
        let text = "가나다라마바사".repeat(50); // 1050 bytes, 3 bytes per char
        let cut = truncate_utf8(&text, 300);
        assert_eq!(cut.len(), 300);
        let cut_mid = truncate_utf8(&text, 301);
        assert_eq!(cut_mid.len(), 300);
        assert_eq!(cut_mid, cut);
    }

    #[test]
    fn find_first_and_runs_text_cow_match_find_all_and_runs_text() {
        let tree = json!({
            "a": [{ "target": { "id": 1 } }, { "target": { "id": 2 } }],
            "b": { "target": { "id": 3 } }
        });
        assert_eq!(find_first(&tree, "target").unwrap()["id"], 1);
        assert_eq!(
            find_first_matching(&tree, "target", &|v| v["id"] == 2).unwrap()["id"],
            2
        );
        let single = json!({ "runs": [{ "text": "3:45" }] });
        assert!(matches!(runs_text_cow(Some(&single)), Cow::Borrowed("3:45")));
        let multi = json!({ "runs": [{ "text": "A" }, { "text": " • " }, { "text": "B" }] });
        assert_eq!(subtitle_text(Some(&multi)), "A · B");
        let plain = json!({ "runs": [{ "text": "No Bullet" }] });
        assert_eq!(subtitle_text(Some(&plain)), "No Bullet");
    }

    #[test]
    fn parse_ytcfg_extracts_fields_without_regex() {
        let html = r#"
            <script>ytcfg.set({"VISITOR_DATA": "", "VISITOR_DATA" : "Cg12345_abc",
            "INNERTUBE_CLIENT_VERSION":"1.20261201.01.00",
            "SESSION_INDEX": null, "SESSION_INDEX": "2",
            "DELEGATED_SESSION_ID":"10987654321"});</script>
        "#;
        let cfg = parse_ytcfg(html);
        assert_eq!(cfg.ytmusic_version.as_deref(), Some("1.20261201.01.00"));
        assert_eq!(cfg.visitor_data.as_deref(), Some("Cg12345_abc"));
        assert_eq!(cfg.session_index.as_deref(), Some("2"));
        assert_eq!(cfg.delegated_session_id.as_deref(), Some("10987654321"));
    }

    #[test]
    fn trusted_cookie_origin_allows_only_https_youtube_and_google() {
        let parse = |s: &str| url::Url::parse(s).unwrap();
        assert!(is_trusted_cookie_origin(&parse("https://music.youtube.com/")));
        assert!(is_trusted_cookie_origin(&parse("https://youtube.com/watch")));
        assert!(is_trusted_cookie_origin(&parse("https://www.youtube.com/")));
        assert!(is_trusted_cookie_origin(&parse("https://accounts.google.com/")));
        assert!(is_trusted_cookie_origin(&parse("https://google.com/")));

        assert!(!is_trusted_cookie_origin(&parse("http://music.youtube.com/")));
        assert!(!is_trusted_cookie_origin(&parse("https://music.youtube.com:8443/")));
        assert!(!is_trusted_cookie_origin(&parse("https://evilyoutube.com/")));
        assert!(!is_trusted_cookie_origin(&parse("https://youtube.com.evil.com/")));
        assert!(!is_trusted_cookie_origin(&parse("https://lrclib.net/")));
        assert!(!is_trusted_cookie_origin(&parse("https://user@music.youtube.com/")));
    }

    #[test]
    fn parses_google_account_email_and_name_from_accounts_list() {
        let payload = json!({
            "actions": [{
                "getMultiPageMenuAction": {
                    "menu": {
                        "multiPageMenuRenderer": {
                            "sections": [{
                                "accountSectionListRenderer": {
                                    "header": {
                                        "googleAccountHeaderRenderer": {
                                            "name": { "simpleText": "MayNut" },
                                            "email": { "simpleText": "user.demo@gmail.com" }
                                        }
                                    }
                                }
                            }]
                        }
                    }
                }
            }]
        });
        assert_eq!(
            parse_google_account_info(&payload),
            (
                Some("user.demo@gmail.com".to_string()),
                Some("MayNut".to_string())
            )
        );

        let fallback = json!({
            "activeAccountHeaderRenderer": {
                "accountName": { "runs": [{ "text": "Fallback Name" }] },
                "email": { "runs": [{ "text": "not-an-email" }] }
            }
        });
        assert_eq!(
            parse_google_account_info(&fallback),
            (None, Some("Fallback Name".to_string()))
        );

        let injected = json!({
            "googleAccountHeaderRenderer": {
                "name": { "simpleText": "Bad\nName" },
                "email": { "simpleText": "evil@gmail.com\r\n" }
            }
        });
        assert_eq!(parse_google_account_info(&injected), (None, None));
    }
}
