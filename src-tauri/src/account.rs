use crate::cache::{LookupCache, LOOKUP_TTL_MS};
use crate::error::{AppError, AppResult};
use crate::models::AccountStatus;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};
use url::Url;

pub(crate) const ACCOUNT_CHANGED_EVENT: &str = "account:changed";
const COOKIE_BLOB_MAGIC: &[u8; 4] = b"MDK1";
const PENDING_WIPE_MARKER: &str = ".wipe_account_partition";
const PROFILE_CACHE_KEY_PREFIX: &str = "account_profile:v1:";
const MUSIC_URL: &str = "https://music.youtube.com/";
const LOGIN_URL: &str =
    "https://accounts.google.com/ServiceLogin?service=youtube&continue=https%3A%2F%2Fmusic.youtube.com%2F";

pub(crate) fn zeroize_bytes(buf: &mut [u8]) {
    for byte in buf.iter_mut() {
        // SAFETY: `byte` is a valid, aligned, mutable reference to a `u8` in `buf`.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    std::sync::atomic::compiler_fence(Ordering::SeqCst);
}

const ALLOWED_HOSTS: &[&str] = &[
    "music.youtube.com",
    "www.youtube.com",
    "youtube.com",
    "accounts.youtube.com",
    "accounts.google.com",
    "consent.google.com",
    "consent.youtube.com",
    "gds.google.com",
    "myaccount.google.com",
    "www.google.com",
];

fn allowed_navigation(value: &str) -> bool {
    let Ok(url) = Url::parse(value) else {
        return false;
    };
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() || url.port().is_some() {
        return false;
    }
    url.host_str()
        .is_some_and(|host| ALLOWED_HOSTS.contains(&host))
}

pub(crate) fn extract_sapisid_str(cookie_header: &str) -> Option<&str> {
    extract_cookie_str(cookie_header, "SAPISID")
}

fn extract_cookie_str<'a>(cookie_header: &'a str, name: &str) -> Option<&'a str> {
    for part in cookie_header.split(';') {
        let trimmed = part.trim();
        if let Some(val) = trimmed
            .strip_prefix(name)
            .and_then(|rest| rest.strip_prefix('='))
        {
            if !val.is_empty() {
                return Some(val);
            }
        }
    }
    None
}

pub fn extract_sapisid(cookie_header: &str) -> Option<String> {
    extract_sapisid_str(cookie_header).map(str::to_string)
}

fn format_cookie_header(cookies: &BTreeMap<String, String>) -> String {
    if cookies.is_empty() {
        return String::new();
    }
    let cap: usize = cookies
        .iter()
        .map(|(k, v)| k.len() + v.len() + 3)
        .sum::<usize>()
        .saturating_sub(2);
    let mut out = String::with_capacity(cap);
    for (idx, (k, v)) in cookies.iter().enumerate() {
        if idx > 0 {
            out.push_str("; ");
        }
        out.push_str(k);
        out.push('=');
        out.push_str(v);
    }
    out
}

struct CookieStore {
    map: BTreeMap<String, String>,
    header: Arc<str>,
    has_sapisid: bool,
}

impl CookieStore {
    fn from_map(map: BTreeMap<String, String>) -> Self {
        let mut store = Self {
            map,
            header: Arc::from(""),
            has_sapisid: false,
        };
        store.rebuild_cached();
        store
    }

    fn rebuild_cached(&mut self) {
        self.has_sapisid = self.map.get("SAPISID").is_some_and(|v| !v.is_empty());
        self.header = if self.has_sapisid {
            Arc::from(format_cookie_header(&self.map))
        } else {
            Arc::from("")
        };
    }

    fn clear(&mut self) {
        for val in self.map.values_mut() {
            // SAFETY: zeroizing to all-NUL bytes produces valid UTF-8 immediately before clearing.
            unsafe { zeroize_bytes(val.as_bytes_mut()) };
            val.clear();
        }
        self.map.clear();
        self.header = Arc::from("");
        self.has_sapisid = false;
    }
}

/// Keeps a synchronous cache update and a login/logout from crossing one another.
/// Never hold this across a network await.
pub(crate) struct AccountRead<'a>(RwLockReadGuard<'a, CookieStore>);

impl AccountRead<'_> {
    pub(crate) fn cookie(&self) -> Arc<str> {
        Arc::clone(&self.0.header)
    }
}

pub(crate) fn account_changed() -> AppError {
    AppError::user("계정이 변경되었습니다. 다시 시도해 주세요.")
}

type StatusChangeCallback = Arc<dyn Fn(AccountStatus) + Send + Sync>;
type LoginClosedCallback = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug, Clone, Default)]
struct CachedAccountProfile {
    session_gen: u64,
    email: Option<String>,
    name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PersistedAccountProfile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

fn account_profile_cache_key(sapisid: &str) -> String {
    let digest = Sha256::digest(sapisid.as_bytes());
    format!("{PROFILE_CACHE_KEY_PREFIX}{}", hex::encode(&digest[..16]))
}

/// Cancellation-safe RAII lock guard for single-flight `AtomicBool` flags (BE-11).
pub(crate) struct AtomicFlagGuard {
    flag: Arc<AtomicBool>,
}

impl AtomicFlagGuard {
    pub(crate) fn try_acquire(flag: &Arc<AtomicBool>) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .ok()
            .map(|_| Self {
                flag: Arc::clone(flag),
            })
    }
}

impl Drop for AtomicFlagGuard {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::SeqCst);
    }
}

#[derive(Clone)]
pub struct AccountManager {
    data_dir: PathBuf,
    cookies: Arc<RwLock<CookieStore>>,
    has_sapisid: Arc<AtomicBool>,
    disconnecting: Arc<AtomicBool>,
    persist_lock: Arc<Mutex<()>>,
    session_gen: Arc<AtomicU64>,
    profile: Arc<RwLock<Option<CachedAccountProfile>>>,
    profile_cache: Arc<RwLock<Option<Arc<LookupCache>>>>,
    profile_fetching: Arc<AtomicBool>,
    last_connected: Arc<Mutex<Option<bool>>>,
    on_status_change: Arc<RwLock<Option<StatusChangeCallback>>>,
    on_login_closed: Arc<RwLock<Option<LoginClosedCallback>>>,
    #[cfg(test)]
    read_only: bool,
}

impl AccountManager {
    pub fn new(data_dir: PathBuf) -> Self {
        sweep_pending_partition_wipe(&data_dir);
        let cookies = load_persisted_cookies(&data_dir, true).unwrap_or_default();
        Self::from_cookies(data_dir, cookies)
    }

    #[cfg(test)]
    pub(crate) fn read_only(data_dir: PathBuf) -> Option<Self> {
        let cookies = load_persisted_cookies(&data_dir, false)?;
        let mut account = Self::from_cookies(data_dir, cookies);
        account.read_only = true;
        Some(account)
    }

    fn from_cookies(data_dir: PathBuf, cookies: BTreeMap<String, String>) -> Self {
        let store = CookieStore::from_map(cookies);
        let has_sapisid = store.has_sapisid;
        Self {
            data_dir,
            cookies: Arc::new(RwLock::new(store)),
            has_sapisid: Arc::new(AtomicBool::new(has_sapisid)),
            disconnecting: Arc::new(AtomicBool::new(false)),
            persist_lock: Arc::new(Mutex::new(())),
            session_gen: Arc::new(AtomicU64::new(1)),
            profile: Arc::new(RwLock::new(None)),
            profile_cache: Arc::new(RwLock::new(None)),
            profile_fetching: Arc::new(AtomicBool::new(false)),
            last_connected: Arc::new(Mutex::new(None)),
            on_status_change: Arc::new(RwLock::new(None)),
            on_login_closed: Arc::new(RwLock::new(None)),
            #[cfg(test)]
            read_only: false,
        }
    }

    /// Attaches the persistent `LookupCache` and synchronously seeds the cached profile
    /// for the current SAPISID so cold boot has `(email, name)` immediately without
    /// triggering a redundant `account:changed` remount cascade (A7).
    pub(crate) fn attach_cache(&self, cache: Arc<LookupCache>) {
        *self
            .profile_cache
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&cache));
        if !self.is_connected() {
            return;
        }
        let gen = self.session_generation();
        let cookie = self.read_cookie_arc();
        let Some(sapisid) = extract_sapisid_str(&cookie) else {
            return;
        };
        let key = account_profile_cache_key(sapisid);
        if let Some(persisted) = cache.get_json::<PersistedAccountProfile>(&key) {
            if persisted.email.is_some() || persisted.name.is_some() {
                let mut guard = self.profile.write().unwrap_or_else(|e| e.into_inner());
                if self.is_connected() && self.session_generation() == gen {
                    *guard = Some(CachedAccountProfile {
                        session_gen: gen,
                        email: persisted.email,
                        name: persisted.name,
                    });
                }
            }
        }
    }

    fn current_profile_cache_key(&self) -> Option<String> {
        let guard = self.cookies.read().unwrap_or_else(|e| e.into_inner());
        guard
            .map
            .get("SAPISID")
            .filter(|v| !v.is_empty())
            .map(|s| account_profile_cache_key(s))
    }

    fn remove_persisted_profile(&self, key: Option<String>) {
        let Some(key) = key else { return };
        let cache = self
            .profile_cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(cache) = cache {
            cache.remove(&key);
        }
    }

    pub(crate) fn set_callbacks(
        &self,
        on_status_change: StatusChangeCallback,
        on_login_closed: LoginClosedCallback,
    ) {
        *self
            .on_status_change
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(on_status_change);
        *self
            .on_login_closed
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(on_login_closed);
    }

    fn partition_dir(&self) -> PathBuf {
        self.data_dir.join("Partitions").join("music-account")
    }

    fn cookie_file(&self) -> PathBuf {
        self.data_dir.join("account_cookies.dat")
    }

    fn cookie_tmp_file(&self) -> PathBuf {
        self.data_dir.join("account_cookies.dat.tmp")
    }

    fn wipe_marker_file(&self) -> PathBuf {
        self.data_dir.join(PENDING_WIPE_MARKER)
    }

    fn persist_if_generation(&self, expected_gen: u64, map: &BTreeMap<String, String>) -> bool {
        #[cfg(test)]
        if self.read_only {
            return false;
        }
        let _persist = self
            .persist_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.disconnecting.load(Ordering::SeqCst)
            || self.session_gen.load(Ordering::SeqCst) != expected_gen
        {
            return false;
        }
        if let Err(err) = save_persisted_cookies_locked(&self.data_dir, map) {
            log::error!("Failed to persist account cookies: {err}");
            return false;
        }
        true
    }

    fn clear_memory_and_persisted_files(&self) {
        {
            let mut guard = self.cookies.write().unwrap_or_else(|e| e.into_inner());
            guard.clear();
            self.has_sapisid.store(false, Ordering::Release);
        }
        let _persist = self
            .persist_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for path in [self.cookie_file(), self.cookie_tmp_file()] {
            if let Err(err) = std::fs::remove_file(&path) {
                if err.kind() != std::io::ErrorKind::NotFound {
                    log::warn!("Failed to remove {:?}: {err}", path);
                }
            }
        }
    }

    pub(crate) fn is_connected(&self) -> bool {
        !self.disconnecting.load(Ordering::SeqCst) && self.has_sapisid.load(Ordering::Acquire)
    }

    pub(crate) fn read_cookie_arc(&self) -> Arc<str> {
        if self.disconnecting.load(Ordering::SeqCst) || !self.has_sapisid.load(Ordering::Acquire) {
            return Arc::from("");
        }
        Arc::clone(
            &self
                .cookies
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .header,
        )
    }

    pub(crate) fn read_cookie(&self) -> String {
        self.read_cookie_arc().to_string()
    }

    pub(crate) fn session_generation(&self) -> u64 {
        self.session_gen.load(Ordering::SeqCst)
    }

    pub(crate) fn read_session(&self, expected_gen: u64) -> AppResult<AccountRead<'_>> {
        let cookies = self.cookies.read().unwrap_or_else(|e| e.into_inner());
        if self.disconnecting.load(Ordering::SeqCst) || self.session_generation() != expected_gen {
            return Err(account_changed());
        }
        Ok(AccountRead(cookies))
    }

    pub(crate) fn cached_profile(&self) -> Option<(Option<String>, Option<String>)> {
        if !self.is_connected() {
            return None;
        }
        let current_gen = self.session_generation();
        let guard = self.profile.read().unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .filter(|p| p.session_gen == current_gen)
            .map(|p| (p.email.clone(), p.name.clone()))
    }

    /// Stores the fetched profile for `expected_gen` and persists it to `LookupCache`.
    /// Returns `true` ONLY when the profile actually changed from what was already cached,
    /// avoiding redundant `account:changed` emissions (A7).
    pub(crate) fn set_cached_profile(
        &self,
        expected_gen: u64,
        email: Option<String>,
        name: Option<String>,
    ) -> bool {
        let Ok(account) = self.read_session(expected_gen) else {
            return false;
        };
        let Some(sapisid) = account.0.map.get("SAPISID").filter(|s| !s.is_empty()) else {
            return false;
        };
        let changed = {
            let mut guard = self.profile.write().unwrap_or_else(|e| e.into_inner());
            let same = guard.as_ref().is_some_and(|prev| {
                prev.session_gen == expected_gen && prev.email == email && prev.name == name
            });
            if !same {
                *guard = Some(CachedAccountProfile {
                    session_gen: expected_gen,
                    email: email.clone(),
                    name: name.clone(),
                });
            }
            !same
        };
        if email.is_some() || name.is_some() {
            let cache = self.profile_cache.read().unwrap_or_else(|e| e.into_inner());
            if let Some(cache) = cache.as_ref() {
                cache.set_json(
                    &account_profile_cache_key(sapisid),
                    &PersistedAccountProfile { email, name },
                    LOOKUP_TTL_MS,
                );
            }
        }
        changed
    }

    pub(crate) fn clear_cached_profile(&self) {
        let mut guard = self.profile.write().unwrap_or_else(|e| e.into_inner());
        *guard = None;
    }

    pub(crate) fn try_begin_profile_fetch(&self) -> Option<AtomicFlagGuard> {
        AtomicFlagGuard::try_acquire(&self.profile_fetching)
    }

    pub(crate) fn status(&self) -> AccountStatus {
        let connected = self.is_connected();
        let (email, name) = if connected {
            self.cached_profile().unwrap_or((None, None))
        } else {
            (None, None)
        };
        AccountStatus {
            connected,
            email,
            name,
        }
    }

    pub(crate) fn merge_set_cookies<'a>(&self, expected_gen: u64, headers: impl Iterator<Item = &'a str>) {
        if self.disconnecting.load(Ordering::SeqCst) || !self.has_sapisid.load(Ordering::Acquire) {
            return;
        }
        // Avoid acquiring a write lock on the >95% of responses that carry no Set-Cookie headers.
        let mut headers = headers.peekable();
        if headers.peek().is_none() {
            return;
        }
        let snapshot = {
            let mut guard = self.cookies.write().unwrap_or_else(|e| e.into_inner());
            if self.disconnecting.load(Ordering::SeqCst)
                || !guard.has_sapisid
                || self.session_generation() != expected_gen
            {
                return;
            }
            let mut changed = false;
            let mut sapisid_changed = false;
            for raw in headers {
                if let Some(pair) = raw.split(';').next() {
                    if let Some((name, value)) = pair.split_once('=') {
                        let name = name.trim();
                        let value = value.trim();
                        if !name.is_empty()
                            && !value.is_empty()
                            && guard.map.get(name).map(|v| v.as_str()) != Some(value)
                        {
                            guard.map.insert(name.to_string(), value.to_string());
                            changed = true;
                            sapisid_changed |= name == "SAPISID";
                        }
                    }
                }
            }
            if changed {
                guard.rebuild_cached();
                self.has_sapisid.store(guard.has_sapisid, Ordering::Release);
                let gen = if sapisid_changed {
                    self.session_gen.fetch_add(1, Ordering::SeqCst) + 1
                } else {
                    expected_gen
                };
                Some((gen, sapisid_changed, guard.map.clone()))
            } else {
                None
            }
        };
        if let Some((gen, sapisid_changed, map)) = snapshot {
            if sapisid_changed {
                self.clear_cached_profile();
            }
            self.persist_if_generation(gen, &map);
            if sapisid_changed {
                self.publish(true);
            }
        }
    }

    fn replace_cookies(&self, next_cookies: BTreeMap<String, String>) {
        if self.disconnecting.load(Ordering::SeqCst) {
            return;
        }
        let snapshot = {
            let mut guard = self.cookies.write().unwrap_or_else(|e| e.into_inner());
            if self.disconnecting.load(Ordering::SeqCst) || guard.map == next_cookies {
                None
            } else {
                let sapisid_changed = guard.map.get("SAPISID") != next_cookies.get("SAPISID");
                let gen = if sapisid_changed {
                    self.session_gen.fetch_add(1, Ordering::SeqCst) + 1
                } else {
                    self.session_gen.load(Ordering::SeqCst)
                };
                guard.map = next_cookies;
                guard.rebuild_cached();
                self.has_sapisid.store(guard.has_sapisid, Ordering::Release);
                Some((gen, sapisid_changed, guard.map.clone()))
            }
        };
        if let Some((gen, sapisid_changed, map)) = snapshot {
            if sapisid_changed {
                self.clear_cached_profile();
            }
            self.persist_if_generation(gen, &map);
            self.publish(sapisid_changed);
        }
    }

    fn publish(&self, force: bool) {
        let next = self.status();
        let should_emit = {
            let mut last = self
                .last_connected
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if force || *last != Some(next.connected) {
                *last = Some(next.connected);
                true
            } else {
                false
            }
        };
        if should_emit {
            if let Some(cb) = self
                .on_status_change
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
            {
                cb(next);
            }
        }
    }

    pub(crate) fn open_login(&self, app: &AppHandle) -> AppResult<()> {
        if self.disconnecting.load(Ordering::SeqCst) {
            return Err(AppError::user(
                "계정 연결 해제가 끝난 뒤 다시 시도해 주세요.",
            ));
        }
        if let Some(existing) = app.get_webview_window("google-login") {
            let _ = existing.unminimize();
            let _ = existing.show();
            let _ = existing.set_focus();
            return Ok(());
        }

        let target_url = if self.status().connected {
            MUSIC_URL
        } else {
            LOGIN_URL
        };
        let parsed = Url::parse(target_url).map_err(|e| AppError::internal(e.to_string()))?;
        sweep_pending_partition_wipe(&self.data_dir);
        let partition_dir = self.partition_dir();
        let _ = std::fs::create_dir_all(&partition_dir);

        let account_nav = self.clone();
        let account_close = self.clone();
        let app_for_poll = app.clone();
        let account_poll = self.clone();

        let builder = WebviewWindowBuilder::new(app, "google-login", WebviewUrl::External(parsed))
            .title("Google 로그인")
            .inner_size(1060.0, 800.0)
            .center()
            .resizable(true)
            .decorations(true)
            .data_directory(partition_dir)
            .disable_drag_drop_handler()
            .devtools(cfg!(debug_assertions))
            .on_navigation(move |url| allowed_navigation(url.as_str()))
            .on_page_load(move |win, _| {
                extract_cookies_from_webview(&win, &account_nav);
            });

        let login_window = builder.build().map_err(|_| {
            AppError::user("Google 로그인 페이지를 열 수 없습니다. 인터넷 연결을 확인해 주세요.")
        })?;

        #[cfg(windows)]
        configure_login_webview(&login_window);

        let win_for_close = login_window.clone();
        login_window.on_window_event(move |event| {
            match event {
                tauri::WindowEvent::CloseRequested { .. } => {
                    // Best-effort final cookie read while webview is still alive
                    extract_cookies_from_webview(&win_for_close, &account_close);
                }
                tauri::WindowEvent::Destroyed => {
                    if let Some(cb) = account_close
                        .on_login_closed
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_ref()
                    {
                        cb();
                    }
                    account_close.publish(true);
                }
                _ => {}
            }
        });

        // Poll cookies periodically while login window is open so status updates as soon as user signs in
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(800)).await;
                let Some(win) = app_for_poll.get_webview_window("google-login") else {
                    break;
                };
                extract_cookies_from_webview(&win, &account_poll);
            }
        });

        Ok(())
    }

    pub(crate) async fn disconnect(&self, app: &AppHandle) -> AppResult<()> {
        // RAII guard ensures `disconnecting` always resets even if this future is cancelled/dropped (BE-11).
        let Some(disconnect_guard) = AtomicFlagGuard::try_acquire(&self.disconnecting) else {
            return Err(AppError::user("계정 연결 해제가 진행 중입니다."));
        };
        let prev_profile_key = self.current_profile_cache_key();
        // Serialize the generation change with synchronous account-bound cache updates.
        {
            let _cookies = self.cookies.write().unwrap_or_else(|e| e.into_inner());
            self.session_gen.fetch_add(1, Ordering::SeqCst);
        }
        self.clear_cached_profile();
        self.remove_persisted_profile(prev_profile_key);

        // Clear cookies in login window if open and wait for DeleteAllCookies before destroying it.
        if let Some(win) = app.get_webview_window("google-login") {
            #[cfg(windows)]
            clear_webview_cookies(&win).await;
            let _ = win.destroy();
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }

        self.clear_memory_and_persisted_files();

        // Wipe the isolated music-account WebView2 profile directory completely
        let partition = self.partition_dir();
        for _ in 0..5 {
            if !partition.exists() {
                break;
            }
            if std::fs::remove_dir_all(&partition).is_ok() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        }

        let marker = self.wipe_marker_file();
        if partition.exists() {
            log::warn!(
                "WebView2 partition {:?} remained locked after disconnect; scheduling startup wipe",
                partition
            );
            let _ = std::fs::create_dir_all(&self.data_dir);
            if let Err(err) = std::fs::write(&marker, b"1") {
                log::error!("Failed to write pending partition wipe marker: {err}");
            }
        } else {
            let _ = std::fs::remove_file(&marker);
        }

        drop(disconnect_guard);
        self.publish(true);
        Ok(())
    }
}

#[cfg(windows)]
fn configure_login_webview(win: &tauri::WebviewWindow) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2, ICoreWebView2NewWindowRequestedEventArgs,
    };
    use webview2_com::NewWindowRequestedEventHandler;
    use windows_core::{HSTRING, PWSTR};

    let _ = win.with_webview(|wv| unsafe {
        let Ok(core) = wv.controller().CoreWebView2() else {
            return;
        };
        crate::suspend::harden_core_webview2(&core);
        let mut nw_token = 0i64;
        let _ = core.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(
                move |sender: Option<ICoreWebView2>,
                      args: Option<ICoreWebView2NewWindowRequestedEventArgs>| {
                    if let Some(args) = args {
                        let _ = args.SetHandled(true);
                        let mut uri = PWSTR::null();
                        if args.Uri(&mut uri).is_ok() && !uri.is_null() {
                            if let Ok(url_str) = uri.to_string() {
                                if allowed_navigation(&url_str) {
                                    if let Some(webview) = sender {
                                        let _ = webview.Navigate(&HSTRING::from(url_str));
                                    }
                                }
                            }
                            windows::Win32::System::Com::CoTaskMemFree(Some(uri.0 as *const _));
                        }
                    }
                    Ok(())
                },
            )),
            &mut nw_token,
        );
    });
}

#[cfg(windows)]
async fn clear_webview_cookies(win: &tauri::WebviewWindow) {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_2;
    use windows_core::Interface;

    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let dispatched = win.with_webview(move |wv| unsafe {
        if let Ok(core) = wv.controller().CoreWebView2() {
            if let Ok(core2) = core.cast::<ICoreWebView2_2>() {
                if let Ok(mgr) = core2.CookieManager() {
                    let _ = mgr.DeleteAllCookies();
                }
            }
        }
        let _ = tx.send(());
    });
    if dispatched.is_ok() {
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), rx).await;
    }
}

#[cfg(windows)]
fn extract_cookies_from_webview(win: &tauri::WebviewWindow, account: &AccountManager) {
    use webview2_com::GetCookiesCompletedHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2CookieList, ICoreWebView2_2};
    use windows_core::{HSTRING, Interface, PWSTR};

    let account = account.clone();
    let _ = win.with_webview(move |wv| unsafe {
        let Ok(core) = wv.controller().CoreWebView2() else {
            return;
        };
        let Ok(core2) = core.cast::<ICoreWebView2_2>() else {
            return;
        };
        let Ok(mgr) = core2.CookieManager() else {
            return;
        };

        let uri = HSTRING::from(MUSIC_URL);
        let handler = GetCookiesCompletedHandler::create(Box::new(
            move |result, list: Option<ICoreWebView2CookieList>| {
                if result.is_err() {
                    return Ok(());
                }
                let Some(list) = list else {
                    return Ok(());
                };
                let mut count = 0u32;
                if list.Count(&mut count).is_err() {
                    return Ok(());
                }
                let mut map = BTreeMap::new();
                for idx in 0..count {
                    if let Ok(cookie) = list.GetValueAtIndex(idx) {
                        let mut name_ptr = PWSTR::null();
                        let mut val_ptr = PWSTR::null();
                        let name_ok = cookie.Name(&mut name_ptr).is_ok();
                        let val_ok = cookie.Value(&mut val_ptr).is_ok();
                        let name = if !name_ptr.is_null() {
                            let s = name_ptr.to_string().unwrap_or_default();
                            windows::Win32::System::Com::CoTaskMemFree(Some(name_ptr.0 as *const _));
                            s
                        } else {
                            String::new()
                        };
                        let val = if !val_ptr.is_null() {
                            let s = val_ptr.to_string().unwrap_or_default();
                            windows::Win32::System::Com::CoTaskMemFree(Some(val_ptr.0 as *const _));
                            s
                        } else {
                            String::new()
                        };
                        if name_ok && val_ok && !name.is_empty() && !val.is_empty() {
                            map.insert(name, val);
                        }
                    }
                }
                account.replace_cookies(map);
                Ok(())
            },
        ));
        let _ = mgr.GetCookies(&uri, &handler);
    });
}

#[cfg(not(windows))]
fn extract_cookies_from_webview(_win: &tauri::WebviewWindow, _account: &AccountManager) {}

#[cfg(windows)]
pub(crate) fn dpapi_protect(plain: &[u8]) -> Option<Vec<u8>> {
    use windows::Win32::Foundation::LocalFree;
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let cb_data = u32::try_from(plain.len()).ok()?;
    unsafe {
        let input = CRYPT_INTEGER_BLOB {
            cbData: cb_data,
            pbData: plain.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        let ok = CryptProtectData(
            &input,
            windows_core::PCWSTR::null(),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        );
        if ok.is_err() || output.pbData.is_null() {
            return None;
        }
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let vec = slice.to_vec();
        let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(output.pbData as *mut _)));
        Some(vec)
    }
}

#[cfg(windows)]
pub(crate) fn dpapi_unprotect(cipher: &[u8]) -> Option<Vec<u8>> {
    use windows::Win32::Foundation::LocalFree;
    use windows::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let cb_data = u32::try_from(cipher.len()).ok()?;
    unsafe {
        let input = CRYPT_INTEGER_BLOB {
            cbData: cb_data,
            pbData: cipher.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        let ok = CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        );
        if ok.is_err() || output.pbData.is_null() {
            return None;
        }
        let out_slice = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let vec = out_slice.to_vec();
        zeroize_bytes(out_slice);
        let _ = LocalFree(Some(windows::Win32::Foundation::HLOCAL(output.pbData as *mut _)));
        Some(vec)
    }
}

fn sweep_pending_partition_wipe(data_dir: &Path) {
    let marker = data_dir.join(PENDING_WIPE_MARKER);
    if !marker.exists() {
        return;
    }
    let partition = data_dir.join("Partitions").join("music-account");
    if partition.exists() {
        if let Err(err) = std::fs::remove_dir_all(&partition) {
            log::warn!("Deferred wipe of {:?} failed: {err}", partition);
            return;
        }
    }
    let _ = std::fs::remove_file(&marker);
}

#[cfg(windows)]
fn encode_persisted_cookies_with<F>(
    cookies: &BTreeMap<String, String>,
    protect: F,
) -> AppResult<Vec<u8>>
where
    F: FnOnce(&[u8]) -> Option<Vec<u8>>,
{
    let mut json = serde_json::to_vec(cookies)?;
    let protected = protect(&json);
    zeroize_bytes(&mut json);
    let Some(cipher) = protected else {
        return Err(AppError::internal(
            "DPAPI cookie encryption failed; refusing to write plaintext cookies",
        ));
    };
    let mut out = Vec::with_capacity(COOKIE_BLOB_MAGIC.len() + cipher.len());
    out.extend_from_slice(COOKIE_BLOB_MAGIC);
    out.extend_from_slice(&cipher);
    Ok(out)
}

fn save_persisted_cookies_locked(
    data_dir: &Path,
    cookies: &BTreeMap<String, String>,
) -> AppResult<()> {
    std::fs::create_dir_all(data_dir)?;
    let path = data_dir.join("account_cookies.dat");
    let tmp = data_dir.join("account_cookies.dat.tmp");
    if cookies.is_empty() {
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&tmp);
        return Ok(());
    }
    #[cfg(windows)]
    let bytes = encode_persisted_cookies_with(cookies, dpapi_protect)?;
    #[cfg(not(windows))]
    let bytes = serde_json::to_vec(cookies)?;

    if let Err(err) = std::fs::write(&tmp, &bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err.into());
    }
    if let Err(err) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err.into());
    }
    Ok(())
}

fn load_persisted_cookies(
    data_dir: &Path,
    reencrypt_legacy: bool,
) -> Option<BTreeMap<String, String>> {
    let path = data_dir.join("account_cookies.dat");
    let mut raw = std::fs::read(&path).ok()?;
    #[cfg(windows)]
    {
        if let Some(cipher) = raw.strip_prefix(COOKIE_BLOB_MAGIC) {
            let mut plain = dpapi_unprotect(cipher)?;
            let parsed = serde_json::from_slice::<BTreeMap<String, String>>(&plain).ok();
            zeroize_bytes(&mut plain);
            return parsed;
        }
        // Legacy unprefixed DPAPI blob.
        if let Some(mut plain) = dpapi_unprotect(&raw) {
            let parsed = serde_json::from_slice::<BTreeMap<String, String>>(&plain).ok();
            zeroize_bytes(&mut plain);
            if let Some(ref map) = parsed {
                if reencrypt_legacy && !map.is_empty() {
                    let _ = save_persisted_cookies_locked(data_dir, map);
                }
            }
            return parsed;
        }
        // Legacy plaintext JSON on Windows: parse, zeroize, and re-encrypt to MDK1 rather than keeping plaintext.
        let parsed = serde_json::from_slice::<BTreeMap<String, String>>(&raw).ok();
        zeroize_bytes(&mut raw);
        if let Some(ref map) = parsed {
            if reencrypt_legacy && !map.is_empty() {
                if let Err(err) = save_persisted_cookies_locked(data_dir, map) {
                    log::error!(
                        "Failed to re-encrypt legacy plaintext account cookies with DPAPI: {err}"
                    );
                    return None;
                }
            }
        }
        parsed
    }
    #[cfg(not(windows))]
    {
        let _ = reencrypt_legacy;
        let parsed = serde_json::from_slice::<BTreeMap<String, String>>(&raw).ok();
        zeroize_bytes(&mut raw);
        parsed
    }
}

/// Strictly read-only helper that decrypts `account_cookies.dat` into a `Cookie` header string
/// without touching or modifying any file on disk (used by live integration tests).
#[cfg(test)]
pub(crate) fn load_persisted_cookie_header_readonly(data_dir: &Path) -> Option<String> {
    let cookies = load_persisted_cookies(data_dir, false)?;
    if cookies.get("SAPISID").is_none_or(String::is_empty) {
        return None;
    }
    Some(format_cookie_header(&cookies))
}

#[cfg(test)]
pub(crate) mod prop_bridge {
    use super::*;

    pub(crate) const COOKIE_BLOB_MAGIC: &[u8; 4] = super::COOKIE_BLOB_MAGIC;

    pub(crate) fn allowed_navigation(value: &str) -> bool {
        super::allowed_navigation(value)
    }
    pub(crate) fn extract_cookie_str<'a>(cookie_header: &'a str, name: &str) -> Option<&'a str> {
        super::extract_cookie_str(cookie_header, name)
    }
    pub(crate) fn replace_cookies(acct: &AccountManager, next: BTreeMap<String, String>) {
        acct.replace_cookies(next);
    }
    pub(crate) fn persist_if_generation(
        acct: &AccountManager,
        expected_gen: u64,
        map: &BTreeMap<String, String>,
    ) -> bool {
        acct.persist_if_generation(expected_gen, map)
    }
    pub(crate) fn simulate_disconnect(acct: &AccountManager) {
        let prev_profile_key = acct.current_profile_cache_key();
        acct.session_gen.fetch_add(1, Ordering::SeqCst);
        acct.clear_cached_profile();
        acct.remove_persisted_profile(prev_profile_key);
        acct.clear_memory_and_persisted_files();
    }
    #[cfg(windows)]
    pub(crate) fn encode_persisted_cookies_with<F>(
        cookies: &BTreeMap<String, String>,
        protect: F,
    ) -> AppResult<Vec<u8>>
    where
        F: FnOnce(&[u8]) -> Option<Vec<u8>>,
    {
        super::encode_persisted_cookies_with(cookies, protect)
    }
    pub(crate) fn save_persisted_cookies_locked(
        data_dir: &Path,
        cookies: &BTreeMap<String, String>,
    ) -> AppResult<()> {
        super::save_persisted_cookies_locked(data_dir, cookies)
    }
    pub(crate) fn load_persisted_cookies(
        data_dir: &Path,
        reencrypt_legacy: bool,
    ) -> Option<BTreeMap<String, String>> {
        super::load_persisted_cookies(data_dir, reencrypt_legacy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowed_navigation_enforces_https_and_host_allowlist() {
        assert!(allowed_navigation("https://music.youtube.com/"));
        assert!(allowed_navigation("https://accounts.google.com/ServiceLogin?service=youtube"));
        assert!(!allowed_navigation("http://music.youtube.com/"));
        assert!(!allowed_navigation("https://evil.example.com/"));
        assert!(!allowed_navigation("https://music.youtube.com:8443/"));
        assert!(!allowed_navigation("https://user@music.youtube.com/"));
    }

    #[test]
    fn extracts_sapisid_from_cookie_header() {
        let header = "SID=abc; SAPISID=12345/xyz; PREF=tz=Asia.Seoul";
        assert_eq!(extract_sapisid(header).as_deref(), Some("12345/xyz"));
        assert_eq!(extract_sapisid("SID=abc"), None);
    }

    #[test]
    fn replace_cookies_skips_redundant_writes_and_deduplicates_events() {
        let unique = format!(
            "melodesk-account-test-{}-{}",
            std::process::id(),
            crate::models::now_unix_ms()
        );
        let dir = std::env::temp_dir().join(unique);
        let mgr = AccountManager::new(dir.clone());
        let events = Arc::new(std::sync::Mutex::new(Vec::<AccountStatus>::new()));
        let events_cb = Arc::clone(&events);
        mgr.set_callbacks(
            Arc::new(move |st| events_cb.lock().unwrap().push(st)),
            Arc::new(|| {}),
        );

        let mut initial = BTreeMap::new();
        initial.insert("SAPISID".to_string(), "tok1".to_string());
        initial.insert("SID".to_string(), "sid1".to_string());

        mgr.replace_cookies(initial.clone());
        let cookie_path = dir.join("account_cookies.dat");
        assert!(cookie_path.exists());
        let first_bytes = std::fs::read(&cookie_path).unwrap();
        assert_eq!(events.lock().unwrap().len(), 1);
        assert!(events.lock().unwrap()[0].connected);

        // Identical map must NOT re-encrypt/rewrite account_cookies.dat or re-emit account:changed.
        mgr.replace_cookies(initial.clone());
        let second_bytes = std::fs::read(&cookie_path).unwrap();
        assert_eq!(first_bytes, second_bytes);
        assert_eq!(events.lock().unwrap().len(), 1);

        // Changed cookie value persists to disk without duplicate connected=true event.
        let mut updated = initial;
        updated.insert("PREF".to_string(), "tz=Asia.Seoul".to_string());
        mgr.replace_cookies(updated.clone());
        assert_eq!(load_persisted_cookies(&dir, false), Some(updated));
        assert_eq!(events.lock().unwrap().len(), 1);
        assert!(mgr.is_connected());
        assert!(mgr.read_cookie().contains("PREF=tz=Asia.Seoul"));

        // merge_set_cookies updates cached cookie header immediately.
        mgr.merge_set_cookies(mgr.session_generation(), ["GPS=1; Path=/; HttpOnly"].into_iter());
        assert!(mgr.read_cookie().contains("GPS=1"));

        // Explicit publish(true) emits exactly once.
        mgr.publish(true);
        assert_eq!(events.lock().unwrap().len(), 2);

        // extract_cookie_str does not confuse suffix matches.
        assert_eq!(
            extract_cookie_str("MY_SAPISID=wrong; SAPISID=right", "SAPISID"),
            Some("right")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn response_cookies_cannot_cross_accounts_or_resurrect_an_old_generation() {
        let dir = std::env::temp_dir().join(format!(
            "melodesk-cookie-generation-{}-{}", std::process::id(), crate::models::now_unix_ms()
        ));
        let account = AccountManager::new(dir.clone());
        let login = |id: &str| account.replace_cookies(BTreeMap::from([("SAPISID".into(), id.into())]));
        login("a");
        let first = account.session_generation();
        account.merge_set_cookies(first, ["PREF=1"].into_iter());
        assert!(account.read_session(first).is_ok());
        account.merge_set_cookies(first, ["SAPISID=b"].into_iter());
        assert!(account.read_session(first).is_err());
        account.merge_set_cookies(first, ["SAPISID=a", "PREF=2"].into_iter());
        assert_eq!(extract_sapisid_str(&account.read_cookie_arc()), Some("b"));
        assert!(account.read_cookie().contains("PREF=1"));
        login("a");
        assert!(account.read_session(first).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_mdk1_roundtrip_fail_closed_and_legacy_migration() {
        let unique = format!(
            "melodesk-dpapi-test-{}-{}",
            std::process::id(),
            crate::models::now_unix_ms()
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).unwrap();
        let cookie_path = dir.join("account_cookies.dat");

        let mut map = BTreeMap::new();
        map.insert("SAPISID".to_string(), "secret_sapisid_value".to_string());
        map.insert("SID".to_string(), "secret_sid_value".to_string());

        // Fail-closed: DPAPI failure MUST return Err and never return plaintext bytes.
        assert!(encode_persisted_cookies_with(&map, |_| None).is_err());

        // Normal save writes MDK1 magic prefix + DPAPI ciphertext (no plaintext secrets on disk).
        save_persisted_cookies_locked(&dir, &map).unwrap();
        let raw = std::fs::read(&cookie_path).unwrap();
        assert!(raw.starts_with(COOKIE_BLOB_MAGIC));
        assert!(!raw.windows(b"secret_sapisid_value".len()).any(|w| w == b"secret_sapisid_value"));
        assert_eq!(load_persisted_cookies(&dir, false), Some(map.clone()));

        // Corrupted MDK1 blob fails closed (never falls back to plaintext JSON).
        let mut forged = COOKIE_BLOB_MAGIC.to_vec();
        forged.extend_from_slice(br#"{"SAPISID":"forged"}"#);
        std::fs::write(&cookie_path, &forged).unwrap();
        assert_eq!(load_persisted_cookies(&dir, false), None);

        // Legacy unprefixed DPAPI blob loads cleanly and upgrades to MDK1 when reencrypt_legacy = true.
        let json = serde_json::to_vec(&map).unwrap();
        let legacy_cipher = dpapi_protect(&json).unwrap();
        assert!(!legacy_cipher.starts_with(COOKIE_BLOB_MAGIC));
        std::fs::write(&cookie_path, &legacy_cipher).unwrap();
        assert_eq!(load_persisted_cookies(&dir, true), Some(map.clone()));
        assert!(std::fs::read(&cookie_path).unwrap().starts_with(COOKIE_BLOB_MAGIC));

        // Legacy plaintext JSON is loaded AND immediately re-encrypted to MDK1 on Windows startup.
        std::fs::write(&cookie_path, &json).unwrap();
        let mgr = AccountManager::new(dir.clone());
        assert!(mgr.is_connected());
        let migrated = std::fs::read(&cookie_path).unwrap();
        assert!(migrated.starts_with(COOKIE_BLOB_MAGIC));
        assert!(!migrated.windows(b"secret_sapisid_value".len()).any(|w| w == b"secret_sapisid_value"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn logout_session_gen_prevents_toctou_cookie_resurrection_and_sweeps_wipe_marker() {
        let unique = format!(
            "melodesk-toctou-test-{}-{}",
            std::process::id(),
            crate::models::now_unix_ms()
        );
        let dir = std::env::temp_dir().join(unique);
        let mgr = AccountManager::new(dir.clone());

        let mut initial = BTreeMap::new();
        initial.insert("SAPISID".to_string(), "tok_before_logout".to_string());
        mgr.replace_cookies(initial.clone());
        assert!(mgr.cookie_file().exists());

        // Simulate stale writer capturing session_gen before disconnect begins.
        let stale_gen = mgr.session_gen.load(Ordering::SeqCst);
        std::fs::write(mgr.cookie_tmp_file(), b"stale tmp").unwrap();

        // Simulate disconnect bumping session_gen and clearing memory + both cookie files.
        mgr.session_gen.fetch_add(1, Ordering::SeqCst);
        mgr.clear_memory_and_persisted_files();
        assert!(!mgr.is_connected());
        assert!(!mgr.cookie_file().exists());
        assert!(!mgr.cookie_tmp_file().exists());

        // Stale writer finishing after disconnect must NOT resurrect account_cookies.dat.
        assert!(!mgr.persist_if_generation(stale_gen, &initial));
        assert!(!mgr.cookie_file().exists());

        // Pending wipe marker triggers partition cleanup on next startup.
        let partition = dir.join("Partitions").join("music-account");
        std::fs::create_dir_all(&partition).unwrap();
        std::fs::write(partition.join("Cookies"), b"sqlite").unwrap();
        std::fs::write(dir.join(PENDING_WIPE_MARKER), b"1").unwrap();
        let _restarted = AccountManager::new(dir.clone());
        assert!(!partition.exists());
        assert!(!dir.join(PENDING_WIPE_MARKER).exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn persisted_profile_seeds_cold_start_and_suppresses_duplicate_updates() {
        let dir = std::env::temp_dir().join(format!(
            "melodesk-profile-cache-test-{}-{}",
            std::process::id(),
            crate::models::now_unix_ms()
        ));
        let db = Arc::new(crate::db::Database::open_in_memory().unwrap());
        let cache = Arc::new(LookupCache::new(Arc::clone(&db)));

        let mgr = AccountManager::new(dir.clone());
        mgr.attach_cache(Arc::clone(&cache));
        let mut cookies = BTreeMap::new();
        cookies.insert("SAPISID".into(), "tok_profile_a7".into());
        mgr.replace_cookies(cookies);

        let gen = mgr.session_generation();
        // First profile write returns true (changed) and persists to LookupCache.
        assert!(mgr.set_cached_profile(
            gen,
            Some("user@example.com".into()),
            Some("User".into())
        ));
        // Identical profile write returns false (no spurious account:changed event).
        assert!(!mgr.set_cached_profile(
            gen,
            Some("user@example.com".into()),
            Some("User".into())
        ));

        // Cold restart with fresh AccountManager + fresh LookupCache over same DB seeds synchronously.
        let cold_cache = Arc::new(LookupCache::new(Arc::clone(&db)));
        let cold_mgr = AccountManager::new(dir.clone());
        cold_mgr.attach_cache(cold_cache);
        let st = cold_mgr.status();
        assert!(st.connected);
        assert_eq!(st.email.as_deref(), Some("user@example.com"));
        assert_eq!(st.name.as_deref(), Some("User"));
        assert!(cold_mgr.cached_profile().is_some());

        // BE-11: AtomicFlagGuard releases on drop (cancellation-safe).
        let flag = Arc::new(AtomicBool::new(false));
        {
            let _g = AtomicFlagGuard::try_acquire(&flag).expect("acquired");
            assert!(AtomicFlagGuard::try_acquire(&flag).is_none());
        }
        assert!(!flag.load(Ordering::SeqCst));
        assert!(AtomicFlagGuard::try_acquire(&flag).is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
