use crate::account::{extract_sapisid_str, AccountManager};
use crate::cache::{LookupCache, SessionCache};
use crate::error::{AppError, AppResult, NEED_ACCOUNT};
use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use sha2::Sha256;
use std::borrow::Cow;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;

const DEFAULT_YTMUSIC_VERSION: &str = "1.20260501.01.00";
const DEFAULT_WEB_VERSION: &str = "2.20260501.01.00";
const DESKTOP_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36";
const NEXT_CACHE_TTL: Duration = Duration::from_secs(10);
const NEXT_CACHE_MAX: usize = 16;
const MAX_INNERTUBE_BYTES: usize = 8 * 1024 * 1024;
const YTCFG_CACHE_TTL_MS: u64 = 24 * 60 * 60 * 1000;
const YTCFG_CACHE_KEY_PREFIX: &str = "ytcfg:v1:";

pub(crate) fn is_trusted_cookie_origin(url: &url::Url) -> bool {
    let Some(host) = crate::audio::normalize_https_domain_host(url) else {
        return false;
    };
    crate::audio::is_same_or_subdomain(&host, "youtube.com")
        || crate::audio::is_same_or_subdomain(&host, "google.com")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClientKind {
    YtMusic,
    Web,
}

#[derive(Debug, Clone)]
struct SessionContext {
    sapisid: String,
    cache_key: String,
    session_id: u64,
    ytmusic_version: String,
    visitor_data: Option<String>,
    session_index: String,
    delegated_session_id: Option<String>,
    from_disk_cache: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedYtCfg {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ytmusic_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    visitor_data: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_index: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delegated_session_id: Option<String>,
}

fn ytcfg_cache_key(sapisid: &str) -> String {
    if sapisid.is_empty() {
        return format!("{YTCFG_CACHE_KEY_PREFIX}anon");
    }
    let digest = Sha256::digest(sapisid.as_bytes());
    format!("{YTCFG_CACHE_KEY_PREFIX}{}", hex::encode(&digest[..16]))
}

fn clean_ytcfg_field(value: Option<String>) -> Option<String> {
    value.and_then(|raw| {
        if raw.chars().any(char::is_control) {
            return None;
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            None
        } else if trimmed.len() == raw.len() {
            Some(raw)
        } else {
            Some(trimmed.to_string())
        }
    })
}

pub struct InnerTube {
    http: reqwest::Client,
    account: AccountManager,
    cache: Option<Arc<LookupCache>>,
    state: RwLock<Option<Arc<SessionContext>>>,
    bootstrap_lock: Mutex<()>,
    bootstrap_epoch: AtomicU64,
    next_session_id: AtomicU64,
    next_cache: SessionCache<Arc<Value>>,
    #[cfg(test)]
    base_url_override: Option<String>,
}

impl InnerTube {
    pub fn new(http: reqwest::Client, account: AccountManager) -> Self {
        Self::build(http, account, None)
    }

    pub fn with_cache(
        http: reqwest::Client,
        account: AccountManager,
        cache: Arc<LookupCache>,
    ) -> Self {
        Self::build(http, account, Some(cache))
    }

    fn build(
        http: reqwest::Client,
        account: AccountManager,
        cache: Option<Arc<LookupCache>>,
    ) -> Self {
        Self {
            http,
            account,
            cache,
            state: RwLock::new(None),
            bootstrap_lock: Mutex::new(()),
            bootstrap_epoch: AtomicU64::new(0),
            next_session_id: AtomicU64::new(1),
            next_cache: SessionCache::new(NEXT_CACHE_TTL, NEXT_CACHE_MAX),
            #[cfg(test)]
            base_url_override: None,
        }
    }

    pub(crate) fn http(&self) -> &reqwest::Client {
        &self.http
    }

    pub(crate) fn clear_next_cache(&self) {
        self.next_cache.clear();
    }

    pub(crate) async fn reset(&self) {
        self.bootstrap_epoch.fetch_add(1, Ordering::SeqCst);
        let prev_cache_key = {
            let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
            guard.take().map(|ctx| ctx.cache_key.clone())
        };
        if let Some(cache) = &self.cache {
            if let Some(ref key) = prev_cache_key {
                cache.remove(key);
            }
            let current_cookie = self.account.read_cookie_arc();
            if let Some(sapisid) = extract_sapisid_str(&current_cookie) {
                let current_key = ytcfg_cache_key(sapisid);
                if prev_cache_key.as_deref() != Some(current_key.as_str()) {
                    cache.remove(&current_key);
                }
            }
        }
        // Advance session floor monotonically so stale in-flight requests from before reset
        // cannot regress session_id or repopulate next_cache (BE-02).
        let floor = self.next_session_id.fetch_add(1, Ordering::SeqCst);
        self.next_cache.advance_session(floor);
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

    fn build_cached_context(
        &self,
        sapisid: &str,
        cache_key: String,
        persisted: PersistedYtCfg,
    ) -> Option<Arc<SessionContext>> {
        let ytmusic_version = clean_ytcfg_field(persisted.ytmusic_version)?;
        let visitor_data = clean_ytcfg_field(persisted.visitor_data);
        let session_index =
            clean_ytcfg_field(persisted.session_index).unwrap_or_else(|| "0".to_string());
        let delegated_session_id = clean_ytcfg_field(persisted.delegated_session_id);
        let session_id = self.next_session_id.fetch_add(1, Ordering::SeqCst);
        Some(Arc::new(SessionContext {
            sapisid: sapisid.to_string(),
            cache_key,
            session_id,
            ytmusic_version,
            visitor_data,
            session_index,
            delegated_session_id,
            from_disk_cache: true,
        }))
    }

    async fn bootstrap_live_locked(
        &self,
        cookie: &str,
        sapisid: &str,
        cache_key: String,
    ) -> Arc<SessionContext> {
        let epoch = self.bootstrap_epoch.load(Ordering::SeqCst);
        let bootstrapped = self.bootstrap_ytcfg(cookie).await;
        // Sanitize all HTML-scraped ytcfg fields against header/control-char injection (BE-08).
        let ytmusic_version = clean_ytcfg_field(bootstrapped.ytmusic_version);
        let visitor_data = clean_ytcfg_field(bootstrapped.visitor_data);
        let session_index = clean_ytcfg_field(bootstrapped.session_index);
        let delegated_session_id = clean_ytcfg_field(bootstrapped.delegated_session_id);
        let has_bootstrap_data = ytmusic_version.is_some() || visitor_data.is_some();
        let session_id = self.next_session_id.fetch_add(1, Ordering::SeqCst);
        let ctx = Arc::new(SessionContext {
            sapisid: sapisid.to_string(),
            cache_key: cache_key.clone(),
            session_id,
            ytmusic_version: ytmusic_version
                .unwrap_or_else(|| DEFAULT_YTMUSIC_VERSION.to_string()),
            visitor_data,
            session_index: session_index.unwrap_or_else(|| "0".to_string()),
            delegated_session_id,
            from_disk_cache: false,
        });

        if self.bootstrap_epoch.load(Ordering::SeqCst) == epoch {
            if has_bootstrap_data {
                if let Some(cache) = &self.cache {
                    let persisted = PersistedYtCfg {
                        ytmusic_version: Some(ctx.ytmusic_version.clone()),
                        visitor_data: ctx.visitor_data.clone(),
                        session_index: Some(ctx.session_index.clone()),
                        delegated_session_id: ctx.delegated_session_id.clone(),
                    };
                    cache.set_json(&cache_key, &persisted, YTCFG_CACHE_TTL_MS);
                }
            }
            let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
            *guard = Some(Arc::clone(&ctx));
        }
        ctx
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
        // share a single disk lookup or GET https://music.youtube.com/ instead of thundering-herd fetching.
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
        let cache_key = ytcfg_cache_key(fresh_sapisid);
        if let Some(cache) = &self.cache {
            if let Some(persisted) = cache.get_json::<PersistedYtCfg>(&cache_key) {
                if let Some(ctx) =
                    self.build_cached_context(fresh_sapisid, cache_key.clone(), persisted)
                {
                    if self.bootstrap_epoch.load(Ordering::SeqCst) == epoch {
                        let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
                        *guard = Some(Arc::clone(&ctx));
                    }
                    return ctx;
                }
            }
        }

        self.bootstrap_live_locked(&fresh_cookie, fresh_sapisid, cache_key)
            .await
    }

    async fn refresh_stale_context(&self, stale: &SessionContext) -> Arc<SessionContext> {
        let _bootstrap_guard = self.bootstrap_lock.lock().await;
        let fresh_cookie = self.account.read_cookie_arc();
        let fresh_sapisid = extract_sapisid_str(&fresh_cookie).unwrap_or("");
        {
            let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
            if let Some(ctx) = guard.as_ref() {
                if ctx.sapisid == fresh_sapisid
                    && ctx.session_id != stale.session_id
                    && (!ctx.from_disk_cache || fresh_sapisid != stale.sapisid)
                {
                    return Arc::clone(ctx);
                }
            }
        }

        {
            let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
            if guard
                .as_ref()
                .is_some_and(|ctx| ctx.session_id == stale.session_id)
            {
                *guard = None;
            }
        }
        if let Some(cache) = &self.cache {
            cache.remove(&stale.cache_key);
        }

        let cache_key = ytcfg_cache_key(fresh_sapisid);
        self.bootstrap_live_locked(&fresh_cookie, fresh_sapisid, cache_key)
            .await
    }

    pub(crate) async fn session_id(&self) -> u64 {
        #[cfg(all(debug_assertions, feature = "e2e"))]
        if crate::e2e::enabled() {
            return 1;
        }
        self.get_context().await.session_id
    }

    /// Executes `POST /youtubei/v1/next` (`YtMusic`) for `{ "videoId": video_id }` with
    /// single-flight coalescing and a short session-scoped TTL so simultaneous track-load
    /// callers (`track_info`, `music_lyrics`, `up_next`, `related`, `track_menu`) share one call.
    pub(crate) async fn execute_next_video(&self, video_id: &str) -> AppResult<Arc<Value>> {
        let sid = self.session_id().await;
        self.next_cache
            .get_or_load(sid, video_id, || async {
                let data = self
                    .execute(ClientKind::YtMusic, "/next", json!({ "videoId": video_id }))
                    .await?;
                Ok((Arc::new(data), true))
            })
            .await
    }

    async fn bootstrap_ytcfg(&self, cookie: &str) -> BootstrappedCfg {
        #[cfg(test)]
        let url: Cow<'_, str> = match self.base_url_override.as_deref() {
            Some(base) => Cow::Owned(format!("{base}/")),
            None => Cow::Borrowed("https://music.youtube.com/"),
        };
        #[cfg(test)]
        let req_url: &str = url.as_ref();
        #[cfg(not(test))]
        let req_url: &str = "https://music.youtube.com/";

        let mut req = self
            .http
            .get(req_url)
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

    pub(crate) async fn execute_bytes(
        &self,
        client: ClientKind,
        endpoint: &str,
        mut payload: Value,
    ) -> AppResult<Vec<u8>> {
        #[cfg(all(debug_assertions, feature = "e2e"))]
        if crate::e2e::enabled() {
            return crate::e2e::response(endpoint, &payload);
        }
        let mut cookie = self.account.read_cookie_arc();
        let mut ctx = self.get_context_for_cookie(&cookie).await;
        let clean_ep: Cow<'_, str> = if endpoint.starts_with('/') {
            Cow::Borrowed(endpoint)
        } else {
            Cow::Owned(format!("/{endpoint}"))
        };
        let mut retried = false;

        loop {
            let (origin, referer, base_url, client_name_id, client_name, client_version) =
                match client {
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

            #[cfg(test)]
            let url = if let Some(ref base) = self.base_url_override {
                format!("{base}/youtubei/v1{clean_ep}?prettyPrint=false")
            } else {
                format!("{base_url}{clean_ep}?prettyPrint=false")
            };
            #[cfg(not(test))]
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
            if !status.is_success() {
                if !retried
                    && ctx.from_disk_cache
                    && matches!(status.as_u16(), 400 | 401 | 403)
                {
                    log::info!(
                        "InnerTube {clean_ep} HTTP {} with cached ytcfg; refreshing live ytcfg and retrying once",
                        status.as_u16()
                    );
                    drop(resp);
                    ctx = self.refresh_stale_context(&ctx).await;
                    cookie = self.account.read_cookie_arc();
                    retried = true;
                    continue;
                }
                let bytes = crate::read_bounded_bytes(resp, MAX_INNERTUBE_BYTES)
                    .await
                    .map_err(AppError::internal)?;
                let text = String::from_utf8_lossy(&bytes);
                return Err(AppError::internal(format!(
                    "InnerTube {clean_ep} HTTP {}: {}",
                    status.as_u16(),
                    truncate_utf8(&text, 300)
                )));
            }
            let bytes = crate::read_bounded_bytes(resp, MAX_INNERTUBE_BYTES)
                .await
                .map_err(AppError::internal)?;
            return Ok(bytes);
        }
    }

    pub(crate) async fn execute(
        &self,
        client: ClientKind,
        endpoint: &str,
        payload: Value,
    ) -> AppResult<Value> {
        let bytes = self.execute_bytes(client, endpoint, payload).await?;
        Ok(deserialize_pruned_value(&bytes)?)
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
    let _ = hex::encode_to_slice(digest, &mut hex_buf);
    // SAFETY: hex::encode_to_slice writes only ASCII hex digits '0'..='9' and 'a'..='f'.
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
        ytmusic_version: clean_ytcfg_field(extract_ytcfg_str(html, "\"INNERTUBE_CLIENT_VERSION\"")),
        visitor_data: clean_ytcfg_field(extract_ytcfg_str(html, "\"VISITOR_DATA\"")),
        session_index: clean_ytcfg_field(extract_ytcfg_str(html, "\"SESSION_INDEX\"")),
        delegated_session_id: clean_ytcfg_field(extract_ytcfg_str(
            html,
            "\"DELEGATED_SESSION_ID\"",
        )),
    }
}

/// Returns `true` for high-volume YouTube InnerTube telemetry/logging/layout keys
/// that no parser in MeloDesk reads, allowing single-pass `IgnoredAny` skipping.
#[inline]
pub(crate) fn is_innertube_noise_key(key: &str) -> bool {
    matches!(
        key,
        "responseContext"
            | "trackingParams"
            | "clickTrackingParams"
            | "loggingContext"
            | "loggingDirectives"
            | "accessibility"
            | "accessibilityData"
            | "commandMetadata"
            | "frameworkUpdates"
            | "topbar"
            | "microformat"
            | "adPlacements"
            | "playerAds"
            | "adSlots"
    )
}

struct PrunedValueSeed;

impl<'de> DeserializeSeed<'de> for PrunedValueSeed {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_any(PrunedValueVisitor)
    }
}

struct PrunedValueVisitor;

impl<'de> Visitor<'de> for PrunedValueVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any valid JSON value")
    }

    fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }

    fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
        Ok(Value::Number(v.into()))
    }

    fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
        Ok(Value::Number(v.into()))
    }

    fn visit_f64<E>(self, v: f64) -> Result<Value, E> {
        Ok(serde_json::Number::from_f64(v).map_or(Value::Null, Value::Number))
    }

    fn visit_str<E>(self, v: &str) -> Result<Value, E> {
        Ok(Value::String(v.to_string()))
    }

    fn visit_string<E>(self, v: String) -> Result<Value, E> {
        Ok(Value::String(v))
    }

    fn visit_none<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut vec = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(64));
        while let Some(elem) = seq.next_element_seed(PrunedValueSeed)? {
            vec.push(elem);
        }
        Ok(Value::Array(vec))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut obj = serde_json::Map::new();
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            if is_innertube_noise_key(&key) {
                let _ = map.next_value::<IgnoredAny>()?;
            } else {
                let val = map.next_value_seed(PrunedValueSeed)?;
                obj.insert(key.into_owned(), val);
            }
        }
        Ok(Value::Object(obj))
    }
}

/// Deserializes InnerTube JSON into a `serde_json::Value` while skipping unused YouTube
/// telemetry/logging/accessibility/tracking subtrees in a single streaming pass (`IgnoredAny`).
pub(crate) fn deserialize_pruned_value(bytes: &[u8]) -> serde_json::Result<Value> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let val = PrunedValueSeed.deserialize(&mut de)?;
    de.end()?;
    Ok(val)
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
    find_first_matching(node, key, &|_| true)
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
pub(crate) mod prop_bridge {
    pub(crate) fn clean_ytcfg_field(value: Option<String>) -> Option<String> {
        super::clean_ytcfg_field(value)
    }
    pub(crate) fn ytcfg_cache_key(sapisid: &str) -> String {
        super::ytcfg_cache_key(sapisid)
    }
    pub(crate) fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
        super::truncate_utf8(s, max_bytes)
    }
    pub(crate) fn append_sapisid_hash(
        out: &mut String,
        scheme: &str,
        ts_str: &str,
        token: &str,
        origin: &str,
    ) {
        super::append_sapisid_hash(out, scheme, ts_str, token, origin);
    }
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

        // BE-08: HTML-scraped ytcfg values with control/CRLF characters are rejected.
        let injected_html = "<script>ytcfg.set({\"VISITOR_DATA\":\"bad\r\nX-Injected: 1\",\"INNERTUBE_CLIENT_VERSION\":\"1.0\n2\"});</script>";
        let bad_cfg = parse_ytcfg(injected_html);
        assert_eq!(bad_cfg.visitor_data, None);
        assert_eq!(bad_cfg.ytmusic_version, None);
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
        // BE-08: malformed leading/double/trailing-dot hostnames must be rejected.
        assert!(!is_trusted_cookie_origin(&parse("https://.youtube.com/")));
        assert!(!is_trusted_cookie_origin(&parse("https://a..youtube.com/")));
        assert!(!is_trusted_cookie_origin(&parse("https://youtube.com../")));
        assert!(!is_trusted_cookie_origin(&parse("https://youtube.com./")));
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

    struct TempDirGuard(std::path::PathBuf);

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn make_test_account(tag: &str, sapisid: &str) -> (AccountManager, TempDirGuard) {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "melodesk-innertube-{tag}-{}-{id}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cookies = json!({
            "SAPISID": sapisid,
            "SID": "secret_sid_value_for_test"
        });
        std::fs::write(
            dir.join("account_cookies.dat"),
            serde_json::to_vec(&cookies).unwrap(),
        )
        .unwrap();
        let account = AccountManager::new(dir.clone());
        assert!(account.is_connected());
        (account, TempDirGuard(dir))
    }

    async fn read_http_request(stream: &tokio::net::TcpStream) -> String {
        let mut buf = Vec::new();
        let mut header_end: Option<usize> = None;
        let mut content_len: usize = 0;
        let mut chunk = [0u8; 4096];
        loop {
            if let Some(end) = header_end {
                if buf.len() >= end + content_len {
                    break;
                }
            }
            if stream.readable().await.is_err() {
                break;
            }
            match stream.try_read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let end = pos + 4;
                            header_end = Some(end);
                            let headers = String::from_utf8_lossy(&buf[..pos]);
                            for line in headers.lines().skip(1) {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                Err(_) => break,
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    async fn write_http_response(
        stream: &tokio::net::TcpStream,
        status: &str,
        content_type: &str,
        body: &str,
    ) {
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let bytes = resp.as_bytes();
        let mut written = 0;
        while written < bytes.len() {
            if stream.writable().await.is_err() {
                break;
            }
            match stream.try_write(&bytes[written..]) {
                Ok(0) => break,
                Ok(n) => written += n,
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                Err(_) => break,
            }
        }
    }

    #[test]
    fn ytcfg_cache_key_hashes_sapisid_and_never_exposes_raw_secret() {
        assert_eq!(ytcfg_cache_key(""), "ytcfg:v1:anon");

        let raw_sapisid = "super_secret_sapisid_token/1234567890";
        let key = ytcfg_cache_key(raw_sapisid);
        let expected_hash = hex::encode(&Sha256::digest(raw_sapisid.as_bytes())[..16]);
        assert_eq!(key, format!("ytcfg:v1:{expected_hash}"));
        assert_eq!(key.len(), "ytcfg:v1:".len() + 32);
        assert!(!key.contains(raw_sapisid));
        assert!(!key.contains("super_secret"));
        assert!(!key.contains("1234567890"));
    }

    #[tokio::test]
    async fn cold_start_disk_cache_hit_skips_network_bootstrap_and_reset_evicts_cache() {
        use std::sync::atomic::AtomicUsize;

        let sapisid = "cold_start_secret_sapisid/abc";
        let (account, _dir) = make_test_account("cold-hit", sapisid);
        let db = Arc::new(crate::db::Database::open_in_memory().unwrap());
        let cache = Arc::new(LookupCache::new(Arc::clone(&db)));
        let cache_key = ytcfg_cache_key(sapisid);

        cache.set_json(
            &cache_key,
            &PersistedYtCfg {
                ytmusic_version: Some("1.20269999.01.00".to_string()),
                visitor_data: Some("Cg_cached_visitor".to_string()),
                session_index: Some("2".to_string()),
                delegated_session_id: Some("100020003000".to_string()),
            },
            YTCFG_CACHE_TTL_MS,
        );

        // Verify raw SQLite rows never store raw SAPISID or raw cookie values.
        let rows: Vec<(String, String)> = db
            .with_conn(|conn| {
                let mut stmt = conn.prepare("select key, value from lookup_cache")?;
                let iter = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
                Ok(iter.collect::<Result<Vec<_>, _>>()?)
            })
            .unwrap();
        assert_eq!(rows.len(), 1);
        for (k, v) in &rows {
            assert!(!k.contains(sapisid));
            assert!(!v.contains(sapisid));
            assert!(!v.contains("secret_sid_value_for_test"));
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let bootstrap_hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&bootstrap_hits);
        let server = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                hits_srv.fetch_add(1, Ordering::SeqCst);
                let _ = read_http_request(&stream).await;
                write_http_response(&stream, "500 Internal Server Error", "text/plain", "unexpected")
                    .await;
            }
        });

        let mut yt = InnerTube::with_cache(reqwest::Client::new(), account, Arc::clone(&cache));
        yt.base_url_override = Some(format!("http://{addr}"));

        let ctx = yt.get_context().await;
        assert!(ctx.from_disk_cache);
        assert_eq!(ctx.ytmusic_version, "1.20269999.01.00");
        assert_eq!(ctx.visitor_data.as_deref(), Some("Cg_cached_visitor"));
        assert_eq!(ctx.session_index, "2");
        assert_eq!(ctx.delegated_session_id.as_deref(), Some("100020003000"));
        assert_eq!(
            bootstrap_hits.load(Ordering::SeqCst),
            0,
            "cold-start disk cache hit must skip GET https://music.youtube.com/"
        );

        // reset() must clear in-memory state AND evict persisted ytcfg from both mem & SQLite.
        yt.reset().await;
        assert!(yt.state.read().unwrap().is_none());
        assert!(cache.get_json::<PersistedYtCfg>(&cache_key).is_none());
        let fresh_cache = LookupCache::new(Arc::clone(&db));
        assert!(fresh_cache.get_json::<PersistedYtCfg>(&cache_key).is_none());

        server.abort();
    }

    #[tokio::test]
    async fn execute_self_heals_stale_disk_cache_on_403_and_retries_once() {
        use std::sync::atomic::AtomicUsize;

        let sapisid = "self_heal_secret_sapisid/xyz";
        let (account, _dir) = make_test_account("self-heal", sapisid);
        let db = Arc::new(crate::db::Database::open_in_memory().unwrap());
        let cache = Arc::new(LookupCache::new(Arc::clone(&db)));
        let cache_key = ytcfg_cache_key(sapisid);

        cache.set_json(
            &cache_key,
            &PersistedYtCfg {
                ytmusic_version: Some("1.stale.00".to_string()),
                visitor_data: Some("Cg_stale_vd".to_string()),
                session_index: Some("0".to_string()),
                delegated_session_id: None,
            },
            YTCFG_CACHE_TTL_MS,
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let bootstrap_hits = Arc::new(AtomicUsize::new(0));
        let api_hits = Arc::new(AtomicUsize::new(0));
        let bh = Arc::clone(&bootstrap_hits);
        let ah = Arc::clone(&api_hits);

        let server = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let req = read_http_request(&stream).await;
                let first_line = req.lines().next().unwrap_or("");
                if first_line.starts_with("GET / ") {
                    bh.fetch_add(1, Ordering::SeqCst);
                    let html = r#"<script>ytcfg.set({"INNERTUBE_CLIENT_VERSION":"1.fresh.00","VISITOR_DATA":"Cg_fresh_vd","SESSION_INDEX":"1"});</script>"#;
                    write_http_response(&stream, "200 OK", "text/html", html).await;
                } else if first_line.starts_with("POST /youtubei/v1/browse") {
                    let n = ah.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        assert!(req.contains("1.stale.00"));
                        write_http_response(&stream, "403 Forbidden", "application/json", "{}")
                            .await;
                    } else {
                        assert!(req.contains("1.fresh.00"));
                        assert!(req.contains("Cg_fresh_vd"));
                        write_http_response(
                            &stream,
                            "200 OK",
                            "application/json",
                            r#"{"healed":true}"#,
                        )
                        .await;
                    }
                } else {
                    write_http_response(&stream, "404 Not Found", "text/plain", "not found").await;
                }
            }
        });

        let mut yt = InnerTube::with_cache(reqwest::Client::new(), account, Arc::clone(&cache));
        yt.base_url_override = Some(format!("http://{addr}"));

        let result = yt
            .execute(ClientKind::YtMusic, "/browse", json!({ "browseId": "FEmusic_home" }))
            .await
            .expect("stale disk cache should self-heal and succeed on retry");
        assert_eq!(result["healed"], Value::Bool(true));
        assert_eq!(bootstrap_hits.load(Ordering::SeqCst), 1);
        assert_eq!(api_hits.load(Ordering::SeqCst), 2);

        let ctx = yt.get_context().await;
        assert!(!ctx.from_disk_cache);
        assert_eq!(ctx.ytmusic_version, "1.fresh.00");
        assert_eq!(ctx.visitor_data.as_deref(), Some("Cg_fresh_vd"));

        let persisted = cache.get_json::<PersistedYtCfg>(&cache_key).unwrap();
        assert_eq!(persisted.ytmusic_version.as_deref(), Some("1.fresh.00"));
        assert_eq!(persisted.visitor_data.as_deref(), Some("Cg_fresh_vd"));

        server.abort();
    }

    #[tokio::test]
    async fn execute_self_heal_retries_at_most_once_when_errors_persist() {
        use std::sync::atomic::AtomicUsize;

        let sapisid = "no_loop_secret_sapisid/999";
        let (account, _dir) = make_test_account("no-loop", sapisid);
        let db = Arc::new(crate::db::Database::open_in_memory().unwrap());
        let cache = Arc::new(LookupCache::new(Arc::clone(&db)));
        let cache_key = ytcfg_cache_key(sapisid);

        cache.set_json(
            &cache_key,
            &PersistedYtCfg {
                ytmusic_version: Some("1.stale.00".to_string()),
                visitor_data: Some("Cg_stale_vd".to_string()),
                session_index: Some("0".to_string()),
                delegated_session_id: None,
            },
            YTCFG_CACHE_TTL_MS,
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let bootstrap_hits = Arc::new(AtomicUsize::new(0));
        let api_hits = Arc::new(AtomicUsize::new(0));
        let bh = Arc::clone(&bootstrap_hits);
        let ah = Arc::clone(&api_hits);

        let server = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let req = read_http_request(&stream).await;
                let first_line = req.lines().next().unwrap_or("");
                if first_line.starts_with("GET / ") {
                    bh.fetch_add(1, Ordering::SeqCst);
                    let html = r#"<script>ytcfg.set({"INNERTUBE_CLIENT_VERSION":"1.fresh.00","VISITOR_DATA":"Cg_fresh_vd"});</script>"#;
                    write_http_response(&stream, "200 OK", "text/html", html).await;
                } else {
                    ah.fetch_add(1, Ordering::SeqCst);
                    write_http_response(
                        &stream,
                        "401 Unauthorized",
                        "application/json",
                        r#"{"error":"unauthorized"}"#,
                    )
                    .await;
                }
            }
        });

        let mut yt = InnerTube::with_cache(reqwest::Client::new(), account, Arc::clone(&cache));
        yt.base_url_override = Some(format!("http://{addr}"));

        // First call starts with from_disk_cache == true: 1 original + 1 self-heal retry = 2 API hits, 1 bootstrap.
        let err1 = yt
            .execute(ClientKind::YtMusic, "/browse", json!({}))
            .await
            .unwrap_err();
        assert!(err1.to_string().contains("HTTP 401"));
        assert_eq!(bootstrap_hits.load(Ordering::SeqCst), 1);
        assert_eq!(api_hits.load(Ordering::SeqCst), 2);

        // Second call now runs with from_disk_cache == false: no further bootstrap, no retry.
        let err2 = yt
            .execute(ClientKind::YtMusic, "/browse", json!({}))
            .await
            .unwrap_err();
        assert!(err2.to_string().contains("HTTP 401"));
        assert_eq!(bootstrap_hits.load(Ordering::SeqCst), 1);
        assert_eq!(api_hits.load(Ordering::SeqCst), 3);

        server.abort();
    }
}
