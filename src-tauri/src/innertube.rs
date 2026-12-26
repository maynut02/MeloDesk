use crate::account::{account_changed, extract_sapisid_str, AccountManager, AccountRead};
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
use std::sync::{Arc, RwLock, RwLockReadGuard};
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

pub(crate) struct SessionContext {
    account_generation: u64,
    cache_key: String,
    // The RAM cache follows the configuration, not the identity of an edit.
    pub(crate) session_id: u64,
    ytmusic_version: String,
    visitor_data: Option<String>,
    session_index: String,
    delegated_session_id: Option<String>,
    from_disk_cache: bool,
}

impl SessionContext {
    fn same_account(&self, other: &Self) -> bool {
        self.account_generation == other.account_generation
            && self.session_index == other.session_index
            && self.delegated_session_id == other.delegated_session_id
    }
}

#[derive(Clone)]
struct SessionSlot {
    context: Arc<SessionContext>,
    // A rejected refresh leaves an identity to validate against, never credentials
    // that can be used to send another request without a successful bootstrap.
    needs_refresh: bool,
}

impl SessionSlot {
    fn ready(context: &Arc<SessionContext>) -> Self {
        Self { context: Arc::clone(context), needs_refresh: false }
    }
}

/// Holds both the cookie generation and the selected Google/brand account stable
/// during a synchronous commit. Network requests use an immutable snapshot instead.
pub(crate) struct SessionRead<'a> {
    account: AccountRead<'a>,
    state: RwLockReadGuard<'a, Option<SessionSlot>>,
}

impl SessionRead<'_> {
    fn context(&self) -> &Arc<SessionContext> {
        &self.state.as_ref().expect("session was checked under this read lock").context
    }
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
    state: RwLock<Option<SessionSlot>>,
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
        let prev_cache_key = {
            let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
            self.bootstrap_epoch.fetch_add(1, Ordering::SeqCst);
            guard.take().map(|slot| slot.context.cache_key.clone())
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

    pub(crate) async fn authenticated(&self) -> AppResult<Arc<SessionContext>> {
        let generation = self.account.session_generation();
        self.require_account()?;
        self.context_for_generation(generation).await
    }

    pub(crate) async fn get_context(&self) -> AppResult<Arc<SessionContext>> {
        self.context_for_generation(self.account.session_generation()).await
    }

    pub(crate) fn guard(&self, expected: &SessionContext) -> AppResult<SessionRead<'_>> {
        let account = self.account.read_session(expected.account_generation)?;
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        if !state.as_ref().is_some_and(|slot| !slot.needs_refresh && slot.context.same_account(expected)) {
            return Err(account_changed());
        }
        Ok(SessionRead { account, state })
    }

    fn build_cached_context(
        &self,
        account_generation: u64,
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
            account_generation,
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
        generation: u64,
        epoch: u64,
        cookie: &str,
        cache_key: String,
    ) -> AppResult<Arc<SessionContext>> {
        let bootstrapped = self.bootstrap_ytcfg(generation, cookie).await;
        let _account = self.account.read_session(generation)?;
        // Sanitize all HTML-scraped ytcfg fields against header/control-char injection (BE-08).
        let ytmusic_version = clean_ytcfg_field(bootstrapped.ytmusic_version);
        let visitor_data = clean_ytcfg_field(bootstrapped.visitor_data);
        let session_index = clean_ytcfg_field(bootstrapped.session_index);
        let delegated_session_id = clean_ytcfg_field(bootstrapped.delegated_session_id);
        let has_client_version = ytmusic_version.is_some();
        let has_bootstrap_data = has_client_version || visitor_data.is_some();
        let session_id = self.next_session_id.fetch_add(1, Ordering::SeqCst);
        let ctx = Arc::new(SessionContext {
            account_generation: generation,
            cache_key,
            session_id,
            ytmusic_version: ytmusic_version
                .unwrap_or_else(|| DEFAULT_YTMUSIC_VERSION.to_string()),
            visitor_data,
            session_index: session_index.unwrap_or_else(|| "0".to_string()),
            delegated_session_id,
            from_disk_cache: false,
        });

        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        if self.bootstrap_epoch.load(Ordering::SeqCst) != epoch {
            return Err(account_changed());
        }
        if let Some(previous) = state.as_mut().filter(|slot| slot.context.account_generation == generation) {
            // Validate before *either* cache sees this response. Missing HTML/ytcfg
            // is not evidence that a delegated account reverted to the default user.
            if !has_client_version || !previous.context.same_account(&ctx) {
                previous.needs_refresh = true;
                return Err(if has_client_version {
                    account_changed()
                } else {
                    AppError::user("계정 정보를 확인하지 못했습니다. 잠시 후 다시 시도해 주세요.")
                });
            }
        }
        if has_bootstrap_data {
            if let Some(cache) = &self.cache {
                let persisted = PersistedYtCfg {
                    ytmusic_version: Some(ctx.ytmusic_version.clone()),
                    visitor_data: ctx.visitor_data.clone(),
                    session_index: Some(ctx.session_index.clone()),
                    delegated_session_id: ctx.delegated_session_id.clone(),
                };
                cache.set_json(&ctx.cache_key, &persisted, YTCFG_CACHE_TTL_MS);
            }
        }
        *state = Some(SessionSlot::ready(&ctx));
        Ok(ctx)
    }

    fn current_slot(&self, generation: u64) -> AppResult<Option<SessionSlot>> {
        let _account = self.account.read_session(generation)?;
        let state = self.state.read().unwrap_or_else(|e| e.into_inner());
        Ok(state.as_ref().filter(|slot| slot.context.account_generation == generation).cloned())
    }

    async fn context_for_generation(&self, generation: u64) -> AppResult<Arc<SessionContext>> {
        if let Some(slot) = self.current_slot(generation)?.filter(|slot| !slot.needs_refresh) {
            return Ok(slot.context);
        }

        // Serialize cold starts without switching to another login while queued.
        let _bootstrap = self.bootstrap_lock.lock().await;
        // A reset must not remove the identity we validated against between
        // selecting the old slot and publishing the result of the GET.
        let epoch = self.bootstrap_epoch.load(Ordering::SeqCst);
        if let Some(slot) = self.current_slot(generation)? {
            if !slot.needs_refresh {
                return Ok(slot.context);
            }
            // A queued edit must revalidate the original identity with a GET
            // before any POST, even if a stale disk entry is still present.
            let cookie = self.account.read_session(generation)?.cookie();
            return self.bootstrap_live_locked(generation, epoch, &cookie, slot.context.cache_key.clone()).await;
        }
        let cookie = self.account.read_session(generation)?.cookie();
        let cache_key = ytcfg_cache_key(extract_sapisid_str(&cookie).unwrap_or(""));
        if let Some(cache) = &self.cache {
            if let Some(persisted) = cache.get_json::<PersistedYtCfg>(&cache_key) {
                if let Some(ctx) = self.build_cached_context(generation, cache_key.clone(), persisted) {
                    let _account = self.account.read_session(generation)?;
                    let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
                    if self.bootstrap_epoch.load(Ordering::SeqCst) != epoch {
                        return Err(account_changed());
                    }
                    *state = Some(SessionSlot::ready(&ctx));
                    return Ok(ctx);
                }
            }
        }
        self.bootstrap_live_locked(generation, epoch, &cookie, cache_key).await
    }

    async fn refresh_stale_context(&self, stale: &SessionContext) -> AppResult<()> {
        let _bootstrap = self.bootstrap_lock.lock().await;
        let epoch = self.bootstrap_epoch.load(Ordering::SeqCst);
        let cookie = {
            let current = self.guard(stale)?;
            if current.context().session_id != stale.session_id {
                // Another request already refreshed this configuration.
                return Ok(());
            }
            if let Some(cache) = &self.cache {
                cache.remove(&stale.cache_key);
            }
            current.account.cookie()
        };
        // Keep the old context available until the replacement is ready. Concurrent
        // requests wait on the same bootstrap lock if they hit the same HTTP error.
        self.bootstrap_live_locked(stale.account_generation, epoch, &cookie, stale.cache_key.clone()).await?;
        Ok(())
    }

    pub(crate) async fn session_id(&self) -> AppResult<u64> {
        Ok(self.get_context().await?.session_id)
    }

    /// Executes `POST /youtubei/v1/next` (`YtMusic`) for `{ "videoId": video_id }` with
    /// single-flight coalescing and a short session-scoped TTL so simultaneous track-load
    /// callers (`track_info`, `music_lyrics`, `up_next`, `related`, `track_menu`) share one call.
    pub(crate) async fn execute_next_video(&self, video_id: &str) -> AppResult<Arc<Value>> {
        let session = self.get_context().await?;
        self.execute_next_video_for(&session, video_id).await
    }

    pub(crate) async fn execute_next_video_for(
        &self,
        session: &SessionContext,
        video_id: &str,
    ) -> AppResult<Arc<Value>> {
        let data = self.next_cache
            .get_or_load(session.session_id, video_id, || async {
                let data = self
                    .execute_for(session, ClientKind::YtMusic, "/next", json!({ "videoId": video_id }))
                    .await?;
                Ok((Arc::new(data), true))
            })
            .await?;
        self.guard(session)?;
        Ok(data)
    }

    async fn bootstrap_ytcfg(&self, generation: u64, cookie: &str) -> BootstrappedCfg {
        #[cfg(all(debug_assertions, feature = "e2e"))]
        if crate::e2e::enabled() {
            return BootstrappedCfg::default();
        }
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
        if !resp.status().is_success() {
            return BootstrappedCfg::default();
        }
        if is_trusted_cookie_origin(resp.url()) {
            self.account.merge_set_cookies(
                generation,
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
        payload: Value,
    ) -> AppResult<Vec<u8>> {
        let session = self.get_context().await?;
        self.execute_bytes_for(&session, client, endpoint, payload).await
    }

    pub(crate) async fn execute_bytes_for(
        &self,
        session: &SessionContext,
        client: ClientKind,
        endpoint: &str,
        mut payload: Value,
    ) -> AppResult<Vec<u8>> {
        #[cfg(all(debug_assertions, feature = "e2e"))]
        if crate::e2e::enabled() {
            return crate::e2e::response(endpoint, &payload);
        }
        let clean_ep: Cow<'_, str> = if endpoint.starts_with('/') {
            Cow::Borrowed(endpoint)
        } else {
            Cow::Owned(format!("/{endpoint}"))
        };
        let mut retried = false;

        loop {
            let (cookie, ctx) = {
                let current = self.guard(session)?;
                (current.account.cookie(), Arc::clone(current.context()))
            };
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

            let req = req.json(&payload);
            self.guard(session)?;
            let resp = req.send().await?;
            self.guard(session)?;
            if is_trusted_cookie_origin(resp.url()) {
                self.account.merge_set_cookies(
                    session.account_generation,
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
                    self.refresh_stale_context(&ctx).await?;
                    retried = true;
                    continue;
                }
                // Authenticated error bodies can echo private account and request details.
                let error = format!("InnerTube {clean_ep} HTTP {}", status.as_u16());
                if !cookie.is_empty() {
                    return Err(AppError::internal(error));
                }
                let bytes = crate::read_bounded_bytes(resp, MAX_INNERTUBE_BYTES)
                    .await
                    .map_err(AppError::internal)?;
                let text = String::from_utf8_lossy(&bytes);
                return Err(AppError::internal(format!("{error}: {}", truncate_utf8(&text, 300))));
            }
            let bytes = crate::read_bounded_bytes(resp, MAX_INNERTUBE_BYTES)
                .await
                .map_err(AppError::internal)?;
            self.guard(session)?;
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

    pub(crate) async fn execute_for(
        &self,
        session: &SessionContext,
        client: ClientKind,
        endpoint: &str,
        payload: Value,
    ) -> AppResult<Value> {
        let bytes = self.execute_bytes_for(session, client, endpoint, payload).await?;
        Ok(deserialize_pruned_value(&bytes)?)
    }

    pub(crate) async fn execute_status(
        &self,
        session: &SessionContext,
        client: ClientKind,
        endpoint: &str,
        payload: Value,
    ) -> AppResult<(bool, Value)> {
        match self.execute_for(session, client, endpoint, payload).await {
            Ok(data) => Ok((true, data)),
            Err(err @ AppError::User(_)) => Err(err),
            Err(AppError::Internal(_)) => Ok((false, Value::Null)),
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
    use std::future::Future;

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

    async fn cached_music() -> (
        crate::music::MusicService,
        AccountManager,
        TempDirGuard,
        tokio::net::TcpListener,
    ) {
        let (account, dir) = make_test_account("edit", "account-a");
        let db = Arc::new(crate::db::Database::open_in_memory().unwrap());
        let cache = Arc::new(LookupCache::new(db));
        cache.set_json(
            &ytcfg_cache_key("account-a"),
            &PersistedYtCfg {
                ytmusic_version: Some("1.stale".into()),
                ..Default::default()
            },
            YTCFG_CACHE_TTL_MS,
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(3)).build().unwrap();
        let mut yt = InnerTube::with_cache(http, account.clone(), cache);
        yt.base_url_override = Some(format!("http://{}", listener.local_addr().unwrap()));
        (crate::music::MusicService::new(Arc::new(yt)), account, dir, listener)
    }

    // Run the operation and the loopback server in one task. Each login change
    // happens after the request was actually sent but before its reply, without sleeps.
    async fn respond_while<T>(
        listener: tokio::net::TcpListener,
        operation: impl Future<Output = T>,
        mut respond: impl FnMut(usize, &str, &Value) -> (&'static str, String),
    ) -> T {
        let serve = async {
            for step in 0..=usize::MAX {
                let (stream, _) = listener.accept().await.unwrap();
                let request = read_http_request(&stream).await;
                let path = request.split_whitespace().nth(1).unwrap().split('?').next().unwrap();
                let body = request.split_once("\r\n\r\n").unwrap().1;
                let payload = if body.is_empty() { Value::Null } else { serde_json::from_str(body).unwrap() };
                let (status, response) = respond(step, path, &payload);
                let kind = if path == "/" { "text/html" } else { "application/json" };
                write_http_response(&stream, status, kind, &response).await;
            }
        };
        tokio::select! {
            result = operation => result,
            _ = serve => unreachable!(),
        }
    }

    fn switch_account(account: &AccountManager) {
        crate::account::prop_bridge::replace_cookies(
            account,
            std::collections::BTreeMap::from([("SAPISID".into(), "account-b".into())]),
        );
    }

    #[tokio::test]
    async fn account_switch_during_fallback_stops_paging_and_prevents_edit() {
        for switch_on in [0, 1] {
            let (music, account, _dir, listener) = cached_music().await;
            let request = crate::library::remove_from_playlist(&music, "PLtest", "a", None);
            let mut requests = 0;
            let result = respond_while(listener, request, |step, path, body| {
                assert_eq!(path, "/youtubei/v1/browse", "must not submit an edit");
                requests += 1;
                if step == switch_on {
                    switch_account(&account);
                }
                let data = match step {
                    0 => {
                        assert_eq!(body["browseId"], "VLPLtest");
                        json!({"contents":{"playlistVideoListRenderer":{"targetId":"list","contents":[
                            {"playlistVideoRenderer":{"videoId":"a","setVideoId":"first"}},
                            {"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":"p2"}}}}
                        ]}}})
                    }
                    1 => {
                        assert_eq!(body["continuation"], "p2");
                        json!({"onResponseReceivedActions":[{"appendContinuationItemsAction":{
                            "targetId":"list","continuationItems":[
                                {"playlistVideoRenderer":{"videoId":"b","setVideoId":"other"}}
                            ]
                        }}]})
                    }
                    _ => panic!("unexpected continuation"),
                };
                ("200 OK", data.to_string())
            }).await;
            assert_eq!(requests, switch_on + 1);
            assert_eq!(result.unwrap_err().user_message(), account_changed().user_message());
        }
    }

    #[tokio::test]
    async fn account_switch_during_save_target_lookup_never_sends_a_like() {
        let (music, account, _dir, listener) = cached_music().await;
        let request = crate::library::set_saved(&music, crate::models::CollectionKind::Playlist, "PLtest", true);
        let result = respond_while(listener, request, |step, path, _| {
            assert_eq!(step, 0);
            assert_eq!(path, "/youtubei/v1/browse");
            switch_account(&account);
            ("200 OK", json!({"musicResponsiveHeaderRenderer":{
                "title":{"simpleText":"Test"},
                "buttons":[{"toggleButtonRenderer":{"defaultServiceEndpoint":{
                    "likeEndpoint":{"target":{"playlistId":"PLtest"}}
                }}}]
            }}).to_string())
        }).await;
        assert_eq!(result.unwrap_err().user_message(), account_changed().user_message());
    }

    #[tokio::test]
    async fn playlist_retry_rejects_changed_login_google_user_or_delegated_channel() {
        for change in ["login", "user", "channel"] {
            let (music, account, _dir, listener) = cached_music().await;
            let request = crate::library::delete_playlist(&music, "PLtest");
            let mut requests = 0;
            let result = respond_while(listener, request, |step, path, _| {
                requests += 1;
                match (step, path) {
                    (0, "/youtubei/v1/playlist/delete") => ("403 Forbidden", "{}".into()),
                    (1, "/") => {
                        let mut cfg = json!({"INNERTUBE_CLIENT_VERSION":"1.fresh"});
                        match change {
                            "user" => cfg["SESSION_INDEX"] = json!("1"),
                            "channel" => cfg["DELEGATED_SESSION_ID"] = json!("brand"),
                            _ => switch_account(&account),
                        }
                        ("200 OK", cfg.to_string())
                    }
                    _ => panic!("an edit must not be retried under a different account"),
                }
            }).await;
            assert_eq!(requests, 2);
            assert_eq!(result.unwrap_err().user_message(), account_changed().user_message());
        }
    }

    #[tokio::test]
    async fn queued_edits_revalidate_rejected_refresh_before_sending_any_more_posts() {
        for invalid in [
            json!({"INNERTUBE_CLIENT_VERSION":"1.changed","SESSION_INDEX":"2","DELEGATED_SESSION_ID":"original"}),
            json!({"INNERTUBE_CLIENT_VERSION":"1.changed","SESSION_INDEX":"1","DELEGATED_SESSION_ID":"other"}),
            json!({"INNERTUBE_CLIENT_VERSION":"1.changed"}),
            json!({"SESSION_INDEX":"1","DELEGATED_SESSION_ID":"original"}),
            json!({}),
        ] {
            let (music, _account, _dir, listener) = cached_music().await;
            let cache = music.yt().cache.as_ref().unwrap();
            let key = ytcfg_cache_key("account-a");
            cache.set_json(&key, &PersistedYtCfg {
                ytmusic_version: Some("1.stale".into()),
                session_index: Some("1".into()),
                delegated_session_id: Some("original".into()),
                ..Default::default()
            }, YTCFG_CACHE_TTL_MS);
            let original = music.yt().authenticated().await.unwrap();
            let edits = async {
                for _ in 0..2 {
                    let err = crate::library::delete_playlist(&music, "PLtest").await.unwrap_err();
                    assert!(matches!(err, AppError::User(_)));
                    assert!(cache.get_json::<PersistedYtCfg>(&key).is_none());
                    assert!(music.yt().guard(&original).is_err());
                }
                // A later, valid bootstrap for the original user restores access.
                crate::library::delete_playlist(&music, "PLtest").await.unwrap();
                assert!(music.yt().guard(&original).is_ok());
                assert_eq!(cache.get_json::<PersistedYtCfg>(&key).unwrap().ytmusic_version.as_deref(), Some("1.valid"));
            };
            respond_while(listener, edits, |step, path, _| match (step, path) {
                (0, "/youtubei/v1/playlist/delete") => ("403 Forbidden", "{}".into()),
                (1 | 2, "/") => ("200 OK", invalid.to_string()),
                (3, "/") => ("200 OK", json!({
                    "INNERTUBE_CLIENT_VERSION":"1.valid","SESSION_INDEX":"1","DELEGATED_SESSION_ID":"original"
                }).to_string()),
                (4, "/youtubei/v1/playlist/delete") => ("200 OK", "{}".into()),
                _ => panic!("queued mutation escaped before the original account was verified"),
            }).await;
        }
    }

    #[tokio::test]
    async fn switched_account_does_not_receive_old_success_or_failure_cache_edits() {
        use crate::music::prop_bridge::{service_cache_contains, service_cache_insert};
        for status in ["STATUS_SUCCEEDED", "STATUS_FAILED"] {
            let (music, account, _dir, listener) = cached_music().await;
            let request = crate::library::add_to_playlist(&music, "PLtest", "a", false);
            let result = respond_while(listener, request, |step, path, _| {
                assert_eq!(step, 0);
                assert_eq!(path, "/youtubei/v1/browse/edit_playlist");
                switch_account(&account);
                service_cache_insert(&music, "playlist:PLtest".into(), Arc::new("new playlist"));
                service_cache_insert(&music, "library".into(), Arc::new("new library"));
                ("200 OK", json!({"status": status}).to_string())
            }).await;
            assert_eq!(result.unwrap_err().user_message(), account_changed().user_message());
            assert!(service_cache_contains(&music, "playlist:PLtest"));
            assert!(service_cache_contains(&music, "library"));
        }
    }

    #[tokio::test]
    async fn same_account_cached_config_refresh_allows_fallback_and_edit() {
        for status in ["400 Bad Request", "401 Unauthorized", "403 Forbidden"] {
            let (music, _account, _dir, listener) = cached_music().await;
            let before = music.yt().session_id().await.unwrap();
            let request = crate::library::remove_from_playlist(&music, "PLtest", "a", None);
            let mut requests = 0;
            respond_while(listener, request, |step, path, body| {
                requests += 1;
                match (step, path) {
                    (0, "/youtubei/v1/browse") => (status, "{}".into()),
                    (1, "/") => ("200 OK", json!({"INNERTUBE_CLIENT_VERSION":"1.fresh"}).to_string()),
                    (2, "/youtubei/v1/browse") => ("200 OK", json!({
                        "contents":{"playlistVideoListRenderer":{"contents":[
                            {"playlistVideoRenderer":{"videoId":"a","setVideoId":"row"}}
                        ]}}
                    }).to_string()),
                    (3, "/youtubei/v1/browse/edit_playlist") => {
                        assert_eq!(body["actions"][0]["setVideoId"], "row");
                        ("200 OK", json!({"status":"STATUS_SUCCEEDED"}).to_string())
                    }
                    _ => panic!("unexpected request after config refresh"),
                }
            }).await.unwrap();
            assert_eq!(requests, 4);
            assert_ne!(before, music.yt().session_id().await.unwrap());
        }
    }

    #[tokio::test]
    async fn same_account_edit_retries_once_but_a_prior_login_cannot_submit_again() {
        let (music, account, _dir, listener) = cached_music().await;
        let session = music.yt().authenticated().await.unwrap();
        let edit = crate::library::delete_playlist(&music, "PLtest");
        let mut requests = 0;
        respond_while(listener, edit, |step, path, body| {
            requests += 1;
            match (step, path) {
                (0, "/youtubei/v1/playlist/delete") => ("401 Unauthorized", "{}".into()),
                (1, "/") => ("200 OK", json!({"INNERTUBE_CLIENT_VERSION":"1.fresh"}).to_string()),
                (2, "/youtubei/v1/playlist/delete") => {
                    assert_eq!(body["playlistId"], "PLtest");
                    ("200 OK", "{}".into())
                }
                _ => panic!("unexpected edit request"),
            }
        }).await.unwrap();
        assert_eq!(requests, 3);
        assert!(music.yt().guard(&session).is_ok());
        switch_account(&account);
        let result = music.yt().execute_for(
            &session, ClientKind::Web, "/playlist/delete", json!({"playlistId":"PLtest"}),
        ).await;
        assert_eq!(result.unwrap_err().user_message(), account_changed().user_message());
    }

    #[tokio::test]
    async fn completed_chart_reorders_only_after_same_account_continuation_refresh() {
        use crate::music::PlaylistLoad;
        let (music, _account, _dir, listener) = cached_music().await;
        let row = |video: &str, rank: &str| json!({"musicResponsiveListItemRenderer":{
            "playlistItemData":{"videoId":video},
            "flexColumns":[{"musicResponsiveListItemFlexColumnRenderer":{"text":{"simpleText":"Song"}}}],
            "customIndexColumn":{"musicCustomIndexColumnRenderer":{"text":{"simpleText":rank}}}
        }});
        let id = "VLPL4fGSI1pDJn_chart";
        let pages = async {
            let first = music.playlist_page(id, PlaylistLoad::First).await.unwrap();
            assert!(first.playlist_progress.is_some());
            assert_eq!(first.tracks.iter().map(|t| t.rank).collect::<Vec<_>>(), [Some(3), Some(1)]);
            let all = music.fetch_playlist(id).await.unwrap();
            assert_eq!(all.tracks.iter().map(|t| t.rank).collect::<Vec<_>>(), [Some(1), Some(2), Some(3)]);
        };
        respond_while(listener, pages, |step, path, payload| {
            match (step, path) {
                (0, "/youtubei/v1/browse") => ("200 OK", json!({
                    "musicResponsiveHeaderRenderer":{"title":{"simpleText":"Chart"}},
                    "musicPlaylistShelfRenderer":{
                        "contents":[row("aaaaaaaaaaa","3"), row("bbbbbbbbbbb","1")],
                        "continuations":[{"nextContinuationData":{"continuation":"page2"}}]
                    }
                }).to_string()),
                (1, "/youtubei/v1/browse") => ("401 Unauthorized", "{}".into()),
                (2, "/") => ("200 OK", json!({"INNERTUBE_CLIENT_VERSION":"1.fresh"}).to_string()),
                (3, "/youtubei/v1/browse") => {
                    assert_eq!(payload["continuation"], "page2");
                    assert_eq!(payload["context"]["client"]["clientVersion"], "1.fresh");
                    ("200 OK", json!({"continuationContents":{"musicPlaylistShelfContinuation":{
                        "contents":[row("ccccccccccc","2")]
                    }}}).to_string())
                }
                _ => panic!("unexpected playlist request"),
            }
        }).await;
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

        let ctx = yt.get_context().await.unwrap();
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
                    let html = r#"<script>ytcfg.set({"INNERTUBE_CLIENT_VERSION":"1.fresh.00","VISITOR_DATA":"Cg_fresh_vd","SESSION_INDEX":"0"});</script>"#;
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

        let ctx = yt.get_context().await.unwrap();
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
