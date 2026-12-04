pub mod account;
pub mod audio;
pub mod cache;
pub mod db;
mod error;
pub mod innertube;
pub mod ipc;
mod library;
mod lrclib;
pub mod lyrics;
pub mod lyrics_providers;
mod lyrics_store;
#[cfg(windows)]
mod mini_backdrop;
pub mod models;
pub mod music;
mod music_lyrics;
mod oembed;
pub mod search;
mod songs;
pub mod suspend;
pub mod taskbar;
mod track_info;
pub mod tray;
pub mod updater;
pub mod window_mode;

use account::{AccountManager, ACCOUNT_CHANGED_EVENT};
use audio::{AudioEngineCallbacks, NativeAudioEngine};
use cache::LookupCache;
use db::Database;
use innertube::InnerTube;
use ipc::{
    ipc_call, mini_queue_ready, mini_ready, mini_set_queue_open, mini_start_resize, tray_close,
    tray_playing, tray_run, tray_show, AppState,
};
use models::{PlayerKey, PlayerStatus};
use music::MusicService;
use search::SearchService;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use suspend::{configure_main_webview, SuspendController};
use taskbar::{TaskbarAction, TaskbarController};
use tauri::{Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindowBuilder};
use tray::TrayController;
use updater::UpdateManager;
use window_mode::{
    is_window_visible_on_monitors, load_window_state, save_window_state, WindowModeController,
    MINI_QUEUE_WINDOW_LABEL, MINI_WINDOW_LABEL, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH,
};

const WINDOW_STATE_FILE: &str = "window_state.json";
const MAX_HTTP_REDIRECTS: usize = 5;

fn is_allowed_app_navigation_for(url: &url::Url, debug_mode: bool) -> bool {
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    if url.scheme() == "http"
        && url.host_str() == Some("tauri.localhost")
        && url.port().is_none()
    {
        return true;
    }
    #[cfg(not(windows))]
    if url.scheme() == "tauri"
        && url.host_str() == Some("localhost")
        && url.port().is_none()
    {
        return true;
    }
    debug_mode
        && url.scheme() == "http"
        && matches!(url.host_str(), Some("127.0.0.1") | Some("localhost"))
        && url.port() == Some(5173)
}

pub(crate) fn is_allowed_app_navigation(url: &url::Url) -> bool {
    is_allowed_app_navigation_for(url, cfg!(debug_assertions))
}

fn is_allowed_app_page_url_for(url: &url::Url, expected_path: &str, debug_mode: bool) -> bool {
    is_allowed_app_navigation_for(url, debug_mode) && url.path() == expected_path
}

pub(crate) fn is_allowed_app_page_url(url: &url::Url, expected_path: &str) -> bool {
    is_allowed_app_page_url_for(url, expected_path, cfg!(debug_assertions))
}

#[cfg(any(windows, test))]
pub(crate) fn is_allowed_app_page_navigation(uri: &str, expected_path: &str) -> bool {
    url::Url::parse(uri).is_ok_and(|url| is_allowed_app_page_url(&url, expected_path))
}

#[cfg(any(windows, test))]
fn merge_webview_browser_args(existing: Option<&str>) -> String {
    // Prevent Chromium Viz / DirectComposition partial-swap scissor rects from
    // clipping underneath CSS `backdrop-filter: blur(...)` surfaces (which
    // otherwise sample stale previous-frame foreground pixels across
    // `PageScroll`/`SidePanel` RenderPass boundaries).
    const FLAG: &str = "--ui-disable-partial-swap";
    match existing.map(str::trim).filter(|s| !s.is_empty()) {
        Some(trimmed) if trimmed.split_whitespace().any(|tok| tok == FLAG) => trimmed.to_string(),
        Some(trimmed) => format!("{trimmed} {FLAG}"),
        None => FLAG.to_string(),
    }
}

/// Shared WebView2 browser arguments for all app windows using the default user data folder.
/// Every window sharing the same WebView2 environment MUST pass identical arguments.
#[cfg(windows)]
pub(crate) fn shared_webview_browser_args() -> String {
    let existing = std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").ok();
    merge_webview_browser_args(existing.as_deref())
}

fn is_blocked_ipv4(ip: std::net::Ipv4Addr) -> bool {
    let octets = ip.octets();
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_unspecified()
        || ip.is_multicast()
        || ip.is_documentation()
        // 0.0.0.0/8 ("this host on this network")
        || octets[0] == 0
        // 100.64.0.0/10 (Carrier-Grade NAT shared address space)
        || (octets[0] == 100 && (octets[1] & 0xc0) == 64)
        // 198.18.0.0/15 (benchmarking)
        || (octets[0] == 198 && (octets[1] & 0xfe) == 18)
        // 240.0.0.0/4 (reserved for future use)
        || octets[0] >= 240
}

fn is_blocked_ipv6(ip: std::net::Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_blocked_ipv4(v4);
    }
    let segs = ip.segments();
    // Deprecated IPv4-compatible IPv6 (`::/96`, includes `::` and `::1`).
    if segs[0..6] == [0, 0, 0, 0, 0, 0] {
        return true;
    }
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        // Unique local (`fc00::/7`)
        || (segs[0] & 0xfe00) == 0xfc00
        // Link-local unicast (`fe80::/10`)
        || (segs[0] & 0xffc0) == 0xfe80
        // Site-local deprecated (`fec0::/10`)
        || (segs[0] & 0xffc0) == 0xfec0
        // Documentation (`2001:db8::/32`)
        || (segs[0] == 0x2001 && segs[1] == 0x0db8)
}

pub(crate) fn is_allowed_redirect_target(url: &url::Url) -> bool {
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    match url.host() {
        None => false,
        Some(url::Host::Ipv4(v4)) => !is_blocked_ipv4(v4),
        Some(url::Host::Ipv6(v6)) => !is_blocked_ipv6(v6),
        Some(url::Host::Domain(domain)) => {
            let normalized = domain.trim_end_matches('.').to_ascii_lowercase();
            if normalized.is_empty()
                || normalized == "localhost"
                || normalized.ends_with(".localhost")
                || normalized.ends_with(".local")
                || normalized.ends_with(".internal")
                || normalized.ends_with(".home.arpa")
            {
                return false;
            }
            if let Ok(ip) = normalized.parse::<std::net::IpAddr>() {
                return match ip {
                    std::net::IpAddr::V4(v4) => !is_blocked_ipv4(v4),
                    std::net::IpAddr::V6(v6) => !is_blocked_ipv6(v6),
                };
            }
            true
        }
    }
}

pub(crate) fn build_http_client() -> Result<reqwest::Client, reqwest::Error> {
    let redirect_policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= MAX_HTTP_REDIRECTS {
            return attempt.error("too many redirects");
        }
        if !is_allowed_redirect_target(attempt.url()) {
            return attempt.error("blocked redirect target");
        }
        attempt.follow()
    });
    reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(30))
        .redirect(redirect_policy)
        .build()
}

pub(crate) async fn read_bounded_bytes(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if let Some(cl) = resp.content_length() {
        if cl > max_bytes as u64 {
            return Err(format!(
                "HTTP response Content-Length {cl} exceeds {max_bytes}-byte limit"
            ));
        }
    }
    let initial_cap = resp
        .content_length()
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(0)
        .min(max_bytes)
        .min(64 * 1024);
    let mut buf = Vec::with_capacity(initial_cap);
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("HTTP response read failed: {e}"))?
    {
        let next_len = buf.len().saturating_add(chunk.len());
        if next_len > max_bytes {
            return Err(format!(
                "HTTP response body exceeded {max_bytes}-byte limit"
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

pub(crate) async fn invalidate_session_caches(yt: &InnerTube, music: &MusicService) {
    yt.reset().await;
    music.clear_cache();
    crate::audio::cipher::invalidate_web_remix_session().await;
    crate::audio::cipher::invalidate_session_po_token();
}

pub(crate) fn spawn_account_profile_refresh(
    app: tauri::AppHandle,
    suspend: SuspendController,
    account: AccountManager,
    yt: Arc<InnerTube>,
) {
    if !account.is_connected() || account.cached_profile().is_some() {
        return;
    }
    let Some(guard) = account.try_begin_profile_fetch() else {
        return;
    };
    tauri::async_runtime::spawn(async move {
        let _fetch_guard = guard;
        let gen = account.session_generation();
        let (email, name) = yt.fetch_google_account_info().await;
        if (email.is_some() || name.is_some()) && account.set_cached_profile(gen, email, name) {
            let status = account.status();
            suspend.deliver_to_main(&app, move |h| {
                let _ = h.emit_to("main", ACCOUNT_CHANGED_EVENT, status);
            });
        }
    });
}

fn resolve_app_data_dir(app: &tauri::App) -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        if !appdata.trim().is_empty() {
            return PathBuf::from(appdata).join("MeloDesk");
        }
    }
    app.path()
        .app_data_dir()
        .unwrap_or_else(|_| PathBuf::from("MeloDesk"))
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(state) = app.try_state::<AppState>() {
                let latest = Some(state.player.state());
                if !state
                    .window_mode
                    .exit_mini_if_active(app, &state.suspend, latest.clone())
                {
                    state.suspend.show_and_resume(app, latest);
                }
            } else if let Some(win) = app.get_webview_window("main") {
                let _ = win.unminimize();
                let _ = win.show();
                let _ = win.set_focus();
            }
        }))
        .setup(|app| {
            tauri::async_runtime::spawn_blocking(updater::cleanup_after_update);

            let data_dir = resolve_app_data_dir(app);
            std::fs::create_dir_all(&data_dir)?;

            let db_path = data_dir.join("lyrics.db");
            let db = Arc::new(Database::open(&db_path)?);
            let cache = Arc::new(LookupCache::new(db.clone()));
            let cache_for_prune = Arc::clone(&cache);
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                let _ = tokio::task::spawn_blocking(move || cache_for_prune.prune()).await;
            });

            let http = build_http_client()?;

            let account = AccountManager::new(data_dir.clone());
            let yt = Arc::new(InnerTube::with_cache(
                http.clone(),
                account.clone(),
                cache.clone(),
            ));
            let music = Arc::new(MusicService::new(yt.clone()));
            if account.is_connected() {
                let music_warm = Arc::clone(&music);
                let account_warm = account.clone();
                tauri::async_runtime::spawn(async move {
                    if !account_warm.is_connected() {
                        return;
                    }
                    let _ = tokio::join!(music_warm.fetch_home(""), music_warm.fetch_library());
                });
            }
            let search = Arc::new(SearchService::new(yt.clone()));
            let suspend = SuspendController::new();
            let taskbar = TaskbarController::new(http.clone());
            let tray = TrayController::new();
            let updater = UpdateManager::new();
            let window_state_path = data_dir.join(WINDOW_STATE_FILE);
            let restored_state = load_window_state(&window_state_path);
            let restore_maximized = restored_state.is_some_and(|s| s.maximized);
            let window_mode =
                WindowModeController::new(restored_state, Some(window_state_path.clone()));

            let app_handle = app.handle().clone();
            let suspend_for_player = suspend.clone();
            let taskbar_for_player = taskbar.clone();
            let tray_for_player = tray.clone();
            let wm_for_player = window_mode.clone();
            let app_for_key = app.handle().clone();
            let suspend_for_key = suspend.clone();
            let app_for_xfade = app.handle().clone();
            let suspend_for_xfade = suspend.clone();
            let account_for_cookie = account.clone();

            let runtime = tauri::async_runtime::handle().inner().clone();
            let player = Arc::new(NativeAudioEngine::new(
                http,
                runtime,
                AudioEngineCallbacks {
                    read_cookie: Arc::new(move || account_for_cookie.read_cookie()),
                    on_state: Arc::new(move |state| {
                        let has_track = state.video_id.is_some()
                            && !matches!(state.status, PlayerStatus::Idle);
                        let playing = state.status.is_playing();
                        taskbar_for_player.on_playback_state(&app_handle, has_track, playing);
                        tray_for_player.notify_playing(&app_handle, playing);

                        if wm_for_player.is_mini() {
                            let _ = app_handle.emit_to(
                                MINI_WINDOW_LABEL,
                                "player:changed",
                                &state,
                            );
                            if wm_for_player.is_queue_open() {
                                let _ = app_handle.emit_to(
                                    MINI_QUEUE_WINDOW_LABEL,
                                    "player:changed",
                                    &state,
                                );
                            }
                        }

                        if matches!(state.status, PlayerStatus::Ended | PlayerStatus::Error) {
                            // Track ended or errored while minimized/hidden/suspended MUST wake WebView2
                            // so React advances the queue or updates error UI.
                            suspend_for_player.deliver_to_main(&app_handle, move |h| {
                                let _ = h.emit_to("main", "player:changed", state);
                            });
                        } else if !suspend_for_player.is_suspended() {
                            let _ = app_handle.emit_to("main", "player:changed", state);
                        }
                    }),
                    on_key: Arc::new(move |key: PlayerKey| {
                        suspend_for_key.deliver_to_main(&app_for_key, move |h| {
                            let _ = h.emit_to("main", "player:key", key);
                        });
                    }),
                    on_crossfaded: Arc::new(move |video_id: String| {
                        suspend_for_xfade.deliver_to_main(&app_for_xfade, move |h| {
                            let _ = h.emit_to("main", "player:crossfaded", video_id);
                        });
                    }),
                },
            ));

            let app_for_airplay = app.handle().clone();
            let suspend_for_airplay = suspend.clone();
            let wm_for_airplay = window_mode.clone();
            player.attach_airplay(
                Some(&data_dir),
                Arc::new(move |airplay_state| {
                    if wm_for_airplay.is_mini() {
                        let _ = app_for_airplay.emit_to(
                            MINI_WINDOW_LABEL,
                            "airplay:changed",
                            &airplay_state,
                        );
                        if wm_for_airplay.is_queue_open() {
                            let _ = app_for_airplay.emit_to(
                                MINI_QUEUE_WINDOW_LABEL,
                                "airplay:changed",
                                &airplay_state,
                            );
                        }
                    }
                    if matches!(
                        airplay_state.status,
                        audio::airplay::AirPlayStatus::Error
                            | audio::airplay::AirPlayStatus::Connected
                            | audio::airplay::AirPlayStatus::Disconnected
                    ) {
                        suspend_for_airplay.deliver_to_main(&app_for_airplay, move |h| {
                            let _ = h.emit_to("main", "airplay:changed", airplay_state);
                        });
                    } else if !suspend_for_airplay.is_suspended() {
                        let _ = app_for_airplay.emit_to("main", "airplay:changed", airplay_state);
                    }
                }),
            );

            let player_for_playing = player.clone();
            suspend.set_is_playing_provider(Arc::new(move || {
                player_for_playing.state().status.is_playing()
            }));

            // Account change and login-closed callbacks
            let player_acc = player.clone();
            let app_acc = app.handle().clone();
            let suspend_acc = suspend.clone();
            let account_acc = account.clone();
            let yt_acc = yt.clone();
            let player_closed = player.clone();
            let yt_closed = yt.clone();
            let music_closed = music.clone();
            let account_closed = account.clone();
            let app_closed = app.handle().clone();
            let suspend_closed = suspend.clone();
            account.set_callbacks(
                Arc::new(move |status| {
                    let connected = status.connected;
                    let missing_profile = connected && status.email.is_none() && status.name.is_none();
                    if !connected {
                        player_acc.dispose();
                    }
                    suspend_acc.deliver_to_main(&app_acc, move |h| {
                        let _ = h.emit_to("main", ACCOUNT_CHANGED_EVENT, status);
                    });
                    if missing_profile {
                        spawn_account_profile_refresh(
                            app_acc.clone(),
                            suspend_acc.clone(),
                            account_acc.clone(),
                            yt_acc.clone(),
                        );
                    }
                }),
                Arc::new(move || {
                    player_closed.dispose();
                    let yt_c = yt_closed.clone();
                    let music_c = music_closed.clone();
                    let acc_c = account_closed.clone();
                    let app_c = app_closed.clone();
                    let sus_c = suspend_closed.clone();
                    tauri::async_runtime::spawn(async move {
                        invalidate_session_caches(&yt_c, &music_c).await;
                        spawn_account_profile_refresh(app_c, sus_c, acc_c, yt_c);
                    });
                }),
            );

            spawn_account_profile_refresh(
                app.handle().clone(),
                suspend.clone(),
                account.clone(),
                yt.clone(),
            );

            // Create main window (custom frameless titlebar, #12141c background, min 480x600)
            let shown_once = Arc::new(AtomicBool::new(false));
            let shown_flag = shown_once.clone();
            let mut main_builder = WebviewWindowBuilder::new(
                app,
                "main",
                WebviewUrl::App("index.html".into()),
            )
            .title("MeloDesk")
            .inner_size(1280.0, 860.0)
            .min_inner_size(MIN_WINDOW_WIDTH as f64, MIN_WINDOW_HEIGHT as f64)
            .background_color(tauri::window::Color(0x12, 0x14, 0x1c, 0xff))
            .decorations(false)
            .shadow(true)
            .resizable(true)
            .visible(false)
            .center()
            .disable_drag_drop_handler()
            .devtools(cfg!(debug_assertions))
            .on_navigation(is_allowed_app_navigation)
            .on_page_load(move |win, payload| {
                if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished)
                    && !shown_flag.swap(true, Ordering::SeqCst)
                {
                    let _ = win.show();
                    if restore_maximized {
                        let _ = win.maximize();
                    }
                    let _ = win.set_focus();
                }
            });
            if let Some(icon) = app.default_window_icon().cloned() {
                main_builder = main_builder.icon(icon)?;
            }
            #[cfg(windows)]
            let main_browser_args = shared_webview_browser_args();
            #[cfg(windows)]
            {
                main_builder = main_builder.additional_browser_args(&main_browser_args);
            }
            let main_win = main_builder.build()?;

            if let Some(saved) = restored_state {
                let monitors = main_win.available_monitors().unwrap_or_default();
                if is_window_visible_on_monitors(saved, &monitors) {
                    let _ = main_win.set_size(PhysicalSize::new(saved.width, saved.height));
                    let _ = main_win.set_position(PhysicalPosition::new(saved.x, saved.y));
                }
            }

            configure_main_webview(&main_win);

            // Attach native Windows SMTC and taskbar preview/toolbar to main window HWND
            #[cfg(windows)]
            if let Ok(hwnd) = main_win.hwnd() {
                player.attach_smtc(hwnd.0 as isize);
            }
            let app_for_meta = app.handle().clone();
            let taskbar_for_meta = taskbar.clone();
            player.set_metadata_listener(Arc::new(move |title, artist, thumbnail_url| {
                taskbar_for_meta.on_metadata(
                    &app_for_meta,
                    &title,
                    &artist,
                    thumbnail_url.as_deref(),
                );
            }));
            let player_for_tb = player.clone();
            let app_for_tb = app.handle().clone();
            let suspend_for_tb = suspend.clone();
            taskbar.attach(
                &main_win,
                Arc::new(move |action| match action {
                    TaskbarAction::Previous => {
                        suspend_for_tb.deliver_to_main(&app_for_tb, |h| {
                            let _ = h.emit_to("main", "player:key", PlayerKey::Previous);
                        });
                    }
                    TaskbarAction::TogglePlayPause => {
                        if player_for_tb.state().status.is_playing() {
                            player_for_tb.pause();
                        } else {
                            player_for_tb.play();
                        }
                    }
                    TaskbarAction::Next => {
                        suspend_for_tb.deliver_to_main(&app_for_tb, |h| {
                            let _ = h.emit_to("main", "player:key", PlayerKey::Next);
                        });
                    }
                }),
            );

            // Emit window:maximized on resize state transitions, persist bounds, & intercept CloseRequested
            let save_seq = Arc::new(AtomicU64::new(0));
            let save_running = Arc::new(AtomicBool::new(false));
            let last_max = Arc::new(Mutex::new(restore_maximized));
            let win_ev = main_win.clone();
            let app_ev = app.handle().clone();
            let player_ev = player.clone();
            let suspend_ev = suspend.clone();
            let taskbar_ev = taskbar.clone();
            let tray_ev = tray.clone();
            let wm_ev = window_mode.clone();
            let state_path_ev = window_state_path.clone();

            let schedule_bounds_save = {
                let wm = window_mode.clone();
                let seq_ctr = save_seq.clone();
                let running = save_running.clone();
                let path = state_path_ev.clone();
                move || {
                    seq_ctr.fetch_add(1, Ordering::SeqCst);
                    if running.swap(true, Ordering::SeqCst) {
                        return;
                    }
                    let wm_c = wm.clone();
                    let seq_c = seq_ctr.clone();
                    let running_c = running.clone();
                    let path_c = path.clone();
                    tauri::async_runtime::spawn(async move {
                        loop {
                            let seen = seq_c.load(Ordering::SeqCst);
                            tokio::time::sleep(std::time::Duration::from_millis(600)).await;
                            if seq_c.load(Ordering::SeqCst) != seen {
                                continue;
                            }
                            if let Some(snapshot) = wm_c.snapshot() {
                                save_window_state(&path_c, snapshot);
                            }
                            running_c.store(false, Ordering::SeqCst);
                            if seq_c.load(Ordering::SeqCst) == seen
                                || running_c.swap(true, Ordering::SeqCst)
                            {
                                break;
                            }
                        }
                    });
                }
            };

            main_win.on_window_event(move |event| match event {
                tauri::WindowEvent::Moved(_) => {
                    wm_ev.capture_bounds(&win_ev);
                    schedule_bounds_save();
                }
                tauri::WindowEvent::Resized(_) => {
                    let is_min = win_ev.is_minimized().unwrap_or(false);
                    if is_min {
                        if !suspend_ev.is_minimized() {
                            let app_min = app_ev.clone();
                            let suspend_min = suspend_ev.clone();
                            let taskbar_min = taskbar_ev.clone();
                            taskbar_ev.capture_then(
                                win_ev.clone(),
                                std::time::Duration::from_millis(160),
                                move || {
                                    if app_min
                                        .get_webview_window("main")
                                        .and_then(|w| w.is_minimized().ok())
                                        .unwrap_or(false)
                                    {
                                        taskbar_min.set_minimized_preview(true);
                                        suspend_min.on_minimized(&app_min);
                                    }
                                },
                            );
                        }
                    } else {
                        taskbar_ev.set_minimized_preview(false);
                        if suspend_ev.is_minimized() {
                            suspend_ev.on_unminimized(&app_ev, Some(player_ev.state()));
                        }
                    }
                    if !wm_ev.is_mini() {
                        if let Ok(max) = win_ev.is_maximized() {
                            let mut guard = last_max.lock().unwrap_or_else(|e| e.into_inner());
                            if *guard != max {
                                *guard = max;
                                let _ = app_ev.emit_to("main", "window:maximized", max);
                            }
                        }
                    }
                    if !is_min {
                        wm_ev.capture_bounds(&win_ev);
                        schedule_bounds_save();
                    }
                }
                tauri::WindowEvent::Focused(true) => {
                    if !win_ev.is_minimized().unwrap_or(false) {
                        taskbar_ev.set_minimized_preview(false);
                    }
                }
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    wm_ev.capture_bounds(&win_ev);
                    if let Some(snapshot) = wm_ev.snapshot() {
                        save_window_state(&state_path_ev, snapshot);
                    }
                    if !suspend_ev.is_quitting() && player_ev.state().status.is_playing() {
                        api.prevent_close();
                        suspend_ev.hide_and_schedule_suspend(&app_ev);
                    } else {
                        suspend_ev.mark_quitting();
                        wm_ev.destroy_mini_only(&app_ev);
                        tray_ev.destroy(&app_ev);
                        player_ev.shutdown_airplay();
                        player_ev.dispose();
                        if let Some(login) = app_ev.get_webview_window("google-login") {
                            let _ = login.destroy();
                        }
                    }
                }
                tauri::WindowEvent::Destroyed => {
                    wm_ev.destroy_mini_only(&app_ev);
                    tray_ev.destroy(&app_ev);
                    player_ev.shutdown_airplay();
                    player_ev.dispose();
                }
                _ => {}
            });

            // Setup system tray icon & custom frameless popup
            tray.setup(app.handle(), player.clone(), suspend.clone())?;

            app.manage(AppState {
                db,
                cache,
                account,
                yt,
                music,
                search,
                player,
                suspend,
                taskbar,
                tray,
                window_mode,
                updater,
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            ipc_call,
            tray_playing,
            tray_show,
            tray_run,
            tray_close,
            mini_ready,
            mini_queue_ready,
            mini_start_resize,
            mini_set_queue_open
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn app_navigation_blocks_localhost_and_non_http_in_release_and_allows_dev_server_in_debug() {
        let parse = |s: &str| url::Url::parse(s).unwrap();

        // Production origin allowed in both release and debug.
        assert!(is_allowed_app_navigation_for(&parse("http://tauri.localhost/"), false));
        assert!(is_allowed_app_navigation_for(
            &parse("http://tauri.localhost/index.html"),
            false
        ));
        assert!(is_allowed_app_navigation_for(
            &parse("http://tauri.localhost/play/dQw4w9WgXcQ"),
            true
        ));

        // Release blocks localhost/127.0.0.1 dev ports and non-HTTP schemes.
        assert!(!is_allowed_app_navigation_for(
            &parse("http://127.0.0.1:5173/index.html"),
            false
        ));
        assert!(!is_allowed_app_navigation_for(
            &parse("http://localhost:5173/mini.html"),
            false
        ));
        assert!(!is_allowed_app_navigation_for(
            &parse("https://tauri.localhost/index.html"),
            false
        ));
        assert!(!is_allowed_app_navigation_for(
            &parse("http://tauri.localhost:8080/index.html"),
            false
        ));
        assert!(!is_allowed_app_navigation_for(
            &parse("ftp://localhost/index.html"),
            false
        ));
        assert!(!is_allowed_app_navigation_for(
            &parse("file://localhost/C:/Windows/win.ini"),
            false
        ));
        assert!(!is_allowed_app_navigation_for(
            &parse("http://user@tauri.localhost/index.html"),
            false
        ));
        assert!(!is_allowed_app_navigation_for(
            &parse("https://music.youtube.com/"),
            false
        ));

        // Debug allows Vite dev server only on port 5173 over http.
        assert!(is_allowed_app_navigation_for(
            &parse("http://127.0.0.1:5173/index.html"),
            true
        ));
        assert!(is_allowed_app_navigation_for(
            &parse("http://localhost:5173/tray.html"),
            true
        ));
        assert!(!is_allowed_app_navigation_for(
            &parse("http://127.0.0.1:8080/index.html"),
            true
        ));
        assert!(!is_allowed_app_navigation_for(
            &parse("https://localhost:5173/index.html"),
            true
        ));
        assert!(!is_allowed_app_navigation_for(
            &parse("ftp://localhost:5173/index.html"),
            true
        ));

        // Page-pinned navigation matches origin AND exact path only.
        assert!(is_allowed_app_page_url_for(
            &parse("http://tauri.localhost/tray.html?seq=1#open"),
            "/tray.html",
            false
        ));
        assert!(is_allowed_app_page_url_for(
            &parse("http://tauri.localhost/mini.html"),
            "/mini.html",
            false
        ));
        assert!(is_allowed_app_page_url_for(
            &parse("http://tauri.localhost/mini-queue.html"),
            "/mini-queue.html",
            false
        ));
        assert!(!is_allowed_app_page_url_for(
            &parse("http://tauri.localhost/index.html"),
            "/tray.html",
            false
        ));
        assert!(!is_allowed_app_page_url_for(
            &parse("http://tauri.localhost/evil/tray.html"),
            "/tray.html",
            false
        ));
        assert!(!is_allowed_app_page_url_for(
            &parse("https://evil.example/tray.html"),
            "/tray.html",
            false
        ));
        assert!(!is_allowed_app_page_navigation("about:blank", "/tray.html"));
    }

    #[test]
    fn redirect_policy_blocks_http_loopback_private_and_local_hosts() {
        let parse = |s: &str| url::Url::parse(s).unwrap();

        assert!(is_allowed_redirect_target(&parse(
            "https://music.youtube.com/browse"
        )));
        assert!(is_allowed_redirect_target(&parse(
            "https://rr1---sn-abc.googlevideo.com/videoplayback"
        )));

        assert!(!is_allowed_redirect_target(&parse(
            "http://music.youtube.com/browse"
        )));
        assert!(!is_allowed_redirect_target(&parse("https://127.0.0.1/")));
        assert!(!is_allowed_redirect_target(&parse("https://192.168.1.1/")));
        assert!(!is_allowed_redirect_target(&parse("https://10.0.0.1/")));
        assert!(!is_allowed_redirect_target(&parse("https://172.16.0.1/")));
        assert!(!is_allowed_redirect_target(&parse(
            "https://169.254.169.254/latest/meta-data"
        )));
        assert!(!is_allowed_redirect_target(&parse("https://0.0.0.0/")));
        assert!(!is_allowed_redirect_target(&parse("https://224.0.0.1/")));
        assert!(!is_allowed_redirect_target(&parse("https://255.255.255.255/")));
        assert!(!is_allowed_redirect_target(&parse("https://[::1]/")));
        assert!(!is_allowed_redirect_target(&parse(
            "https://[::ffff:127.0.0.1]/"
        )));
        assert!(!is_allowed_redirect_target(&parse(
            "https://[::ffff:192.168.1.1]/"
        )));
        assert!(!is_allowed_redirect_target(&parse("https://[fc00::1]/")));
        assert!(!is_allowed_redirect_target(&parse("https://[fe80::1]/")));
        assert!(!is_allowed_redirect_target(&parse("https://localhost/")));
        assert!(!is_allowed_redirect_target(&parse("https://sub.localhost./")));
        assert!(!is_allowed_redirect_target(&parse("https://printer.local/")));
        assert!(!is_allowed_redirect_target(&parse(
            "https://user@music.youtube.com/"
        )));
    }

    #[tokio::test]
    async fn http_client_redirect_policy_and_bounded_reader_enforce_limits() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            for _ in 0..4 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut req_buf = [0u8; 1024];
                let n = sock.read(&mut req_buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&req_buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                match path {
                    "/redirect-http" => {
                        let resp = format!(
                            "HTTP/1.1 302 Found\r\nLocation: http://{addr}/small\r\nContent-Length: 0\r\n\r\n"
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    }
                    "/redirect-lan" => {
                        let resp = "HTTP/1.1 302 Found\r\nLocation: https://192.168.1.1/\r\nContent-Length: 0\r\n\r\n";
                        let _ = sock.write_all(resp.as_bytes()).await;
                    }
                    "/small" => {
                        let resp = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";
                        let _ = sock.write_all(resp.as_bytes()).await;
                    }
                    "/oversized-chunked" => {
                        let header = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
                        let _ = sock.write_all(header.as_bytes()).await;
                        let chunk = "10\r\n0123456789abcdef\r\n";
                        let _ = sock.write_all(chunk.as_bytes()).await;
                        let _ = sock.write_all(chunk.as_bytes()).await;
                        let _ = sock.write_all(b"0\r\n\r\n").await;
                    }
                    _ => {}
                }
            }
        });

        let http = build_http_client().unwrap();

        // Redirects to http://127.0.0.1 and https://192.168.1.1 are blocked by the policy.
        assert!(http
            .get(format!("http://{addr}/redirect-http"))
            .send()
            .await
            .is_err());
        assert!(http
            .get(format!("http://{addr}/redirect-lan"))
            .send()
            .await
            .is_err());

        // Bounded reader succeeds within limit and rejects chunked bodies exceeding limit.
        let ok_resp = http.get(format!("http://{addr}/small")).send().await.unwrap();
        assert_eq!(read_bounded_bytes(ok_resp, 16).await.unwrap(), b"hello");

        let big_resp = http
            .get(format!("http://{addr}/oversized-chunked"))
            .send()
            .await
            .unwrap();
        assert!(read_bounded_bytes(big_resp, 20).await.is_err());

        let _ = server.await;
    }

    #[test]
    fn shared_webview_browser_args_merges_partial_swap_flag_without_duplication() {
        assert_eq!(
            merge_webview_browser_args(None),
            "--ui-disable-partial-swap"
        );
        assert_eq!(
            merge_webview_browser_args(Some("   ")),
            "--ui-disable-partial-swap"
        );
        assert_eq!(
            merge_webview_browser_args(Some("--remote-debugging-port=9222")),
            "--remote-debugging-port=9222 --ui-disable-partial-swap"
        );
        assert_eq!(
            merge_webview_browser_args(Some("--ui-disable-partial-swap --foo")),
            "--ui-disable-partial-swap --foo"
        );
    }
}
