use crate::models::PlayerState;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use url::Url;

const EXTERNAL_HOSTS: &[&str] = &["www.youtube.com", "music.youtube.com", "lrclib.net"];
const GITHUB_HOST: &str = "github.com";
const GITHUB_REPO_OWNER: &str = "maynut02";
const GITHUB_REPO_NAME: &str = "MeloDesk";

fn is_allowed_github_repo_path(path: &str) -> bool {
    let mut segments = path.split('/').skip(1);
    let Some(owner) = segments.next() else {
        return false;
    };
    let Some(repo) = segments.next() else {
        return false;
    };
    if !owner.eq_ignore_ascii_case(GITHUB_REPO_OWNER)
        || !repo.eq_ignore_ascii_case(GITHUB_REPO_NAME)
    {
        return false;
    }
    for seg in segments {
        let lower = seg.to_ascii_lowercase();
        if seg == ".." || lower.contains("%2e") || lower.contains("%2f") || lower.contains("%5c") {
            return false;
        }
    }
    true
}

pub(crate) fn is_safe_external_url(raw: &str) -> Option<String> {
    if raw.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let host = url.host_str()?;
    let allowed = EXTERNAL_HOSTS.contains(&host)
        || (host.eq_ignore_ascii_case(GITHUB_HOST) && is_allowed_github_repo_path(url.path()));
    if !allowed {
        return None;
    }
    let canonical = url.as_str();
    if canonical.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    Some(canonical.to_string())
}

#[cfg(windows)]
pub(crate) fn open_external_url(url: &str) -> bool {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows_core::{w, HSTRING};

    let Some(canonical) = is_safe_external_url(url) else {
        return false;
    };
    unsafe {
        let wide = HSTRING::from(canonical);
        let result = ShellExecuteW(
            None,
            w!("open"),
            &wide,
            None,
            None,
            SW_SHOWNORMAL,
        );
        (result.0 as usize) > 32
    }
}

#[cfg(not(windows))]
pub(crate) fn open_external_url(url: &str) -> bool {
    let Some(canonical) = is_safe_external_url(url) else {
        return false;
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(&canonical);
        c
    };
    #[cfg(not(target_os = "macos"))]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(&canonical);
        c
    };
    cmd.spawn().is_ok()
}

/// Applies common WebView2 hardening shared by main, login, and tray windows:
/// disables default context menus, status bar, release DevTools, all permissions, and downloads.
#[cfg(windows)]
pub(crate) unsafe fn harden_core_webview2(
    core: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2,
) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2ContextMenuRequestedEventArgs, ICoreWebView2DownloadStartingEventArgs,
        ICoreWebView2PermissionRequestedEventArgs, ICoreWebView2_11, ICoreWebView2_4,
        COREWEBVIEW2_PERMISSION_STATE_DENY,
    };
    use webview2_com::{
        ContextMenuRequestedEventHandler, DownloadStartingEventHandler,
        PermissionRequestedEventHandler,
    };
    use windows_core::Interface;

    // Disable WebView2 default browser context menu (DOM `contextmenu` events still fire for React menus),
    // status bar, and release DevTools.
    if let Ok(settings) = core.Settings() {
        let _ = settings.SetAreDefaultContextMenusEnabled(false);
        let _ = settings.SetIsStatusBarEnabled(false);
        #[cfg(not(debug_assertions))]
        {
            let _ = settings.SetAreDevToolsEnabled(false);
        }
    }

    // `SetAreDefaultContextMenusEnabled(false)` only takes effect on the next top-level navigation if
    // `wry` already began navigating before `with_webview` runs. Intercept `ContextMenuRequested`
    // immediately so the default browser menu can never open on the initial SPA document either
    // (DOM `contextmenu` handlers for React menus still run first).
    if let Ok(core11) = core.cast::<ICoreWebView2_11>() {
        let mut cm_token = 0i64;
        let _ = core11.add_ContextMenuRequested(
            &ContextMenuRequestedEventHandler::create(Box::new(
                move |_, args: Option<ICoreWebView2ContextMenuRequestedEventArgs>| {
                    if let Some(args) = args {
                        let _ = args.SetHandled(true);
                    }
                    Ok(())
                },
            )),
            &mut cm_token,
        );
    }

    // Deny all browser permissions (clipboard write does not trigger PermissionRequested; clipboard read is denied).
    let mut perm_token = 0i64;
    let _ = core.add_PermissionRequested(
        &PermissionRequestedEventHandler::create(Box::new(
            move |_, args: Option<ICoreWebView2PermissionRequestedEventArgs>| {
                if let Some(args) = args {
                    let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY);
                }
                Ok(())
            },
        )),
        &mut perm_token,
    );

    // Cancel all file downloads.
    if let Ok(core4) = core.cast::<ICoreWebView2_4>() {
        let mut dl_token = 0i64;
        let _ = core4.add_DownloadStarting(
            &DownloadStartingEventHandler::create(Box::new(
                move |_, args: Option<ICoreWebView2DownloadStartingEventArgs>| {
                    if let Some(args) = args {
                        let _ = args.SetCancel(true);
                        let _ = args.SetHandled(true);
                    }
                    Ok(())
                },
            )),
            &mut dl_token,
        );
    }
}

/// Configures security, external link allowlist, download blocking, and WebView2 context-menu/DevTools settings on the main window.
#[cfg(windows)]
pub fn configure_main_webview(win: &WebviewWindow) {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2NewWindowRequestedEventArgs;
    use webview2_com::NewWindowRequestedEventHandler;
    use windows_core::PWSTR;

    let _ = win.with_webview(|wv| unsafe {
        let Ok(core) = wv.controller().CoreWebView2() else {
            return;
        };

        harden_core_webview2(&core);

        // Intercept target="_blank" / window.open -> open allowlisted HTTPS links in default browser
        let mut nw_token = 0i64;
        let _ = core.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(
                move |_, args: Option<ICoreWebView2NewWindowRequestedEventArgs>| {
                    if let Some(args) = args {
                        let _ = args.SetHandled(true);
                        let mut uri = PWSTR::null();
                        if args.Uri(&mut uri).is_ok() && !uri.is_null() {
                            if let Ok(url_str) = uri.to_string() {
                                open_external_url(&url_str);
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

#[cfg(not(windows))]
pub fn configure_main_webview(_win: &WebviewWindow) {}

type IsPlayingProvider = Arc<dyn Fn() -> bool + Send + Sync>;

/// Manages minimized & hidden-in-tray state and WebView2 `ICoreWebView2_13::TrySuspend()` / `Resume()`
/// and `ICoreWebView2_19::SetMemoryUsageTargetLevel(LOW/NORMAL)` lifecycle.
///
/// When the main window is minimized or hidden to tray, we immediately hide the WebView2 controller
/// (`SetIsVisible(false)`), lower its memory usage target (`LOW`), and schedule `TrySuspend()` after
/// a short settle delay while native Rust audio continues playing. If an event requiring UI queue/error
/// logic occurs (track ended, playback error, next/previous media key, account change), we silently
/// resume the WebView2 (keeping `IsVisible(false)`), deliver the event, and re-suspend it once settled.
#[derive(Clone)]
pub struct SuspendController {
    hidden_in_tray: Arc<AtomicBool>,
    minimized: Arc<AtomicBool>,
    is_suspended: Arc<AtomicBool>,
    quitting: Arc<AtomicBool>,
    suspend_gen: Arc<AtomicU64>,
    is_playing_fn: Arc<std::sync::RwLock<Option<IsPlayingProvider>>>,
}

impl Default for SuspendController {
    fn default() -> Self {
        Self::new()
    }
}

impl SuspendController {
    pub fn new() -> Self {
        Self {
            hidden_in_tray: Arc::new(AtomicBool::new(false)),
            minimized: Arc::new(AtomicBool::new(false)),
            is_suspended: Arc::new(AtomicBool::new(false)),
            quitting: Arc::new(AtomicBool::new(false)),
            suspend_gen: Arc::new(AtomicU64::new(0)),
            is_playing_fn: Arc::new(std::sync::RwLock::new(None)),
        }
    }

    pub fn set_is_playing_provider(&self, f: IsPlayingProvider) {
        *self
            .is_playing_fn
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(f);
    }

    fn currently_playing(&self) -> bool {
        self.is_playing_fn
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|f| f())
    }

    pub fn mark_quitting(&self) {
        self.quitting.store(true, Ordering::SeqCst);
        self.suspend_gen.fetch_add(1, Ordering::SeqCst);
    }

    pub fn is_quitting(&self) -> bool {
        self.quitting.load(Ordering::SeqCst)
    }

    pub fn is_hidden(&self) -> bool {
        self.hidden_in_tray.load(Ordering::SeqCst)
    }

    pub fn is_minimized(&self) -> bool {
        self.minimized.load(Ordering::SeqCst)
    }

    fn is_inactive(&self) -> bool {
        self.hidden_in_tray.load(Ordering::SeqCst) || self.minimized.load(Ordering::SeqCst)
    }

    pub fn is_suspended(&self) -> bool {
        self.is_suspended.load(Ordering::SeqCst)
    }

    pub fn hide_and_schedule_suspend(&self, app: &AppHandle) {
        if self.quitting.load(Ordering::SeqCst) {
            return;
        }
        self.hidden_in_tray.store(true, Ordering::SeqCst);
        if let Some(win) = app.get_webview_window("main") {
            self.mark_webview_inactive(&win);
            let _ = win.hide();
        }
        if !self.is_suspended.load(Ordering::SeqCst) {
            self.schedule_suspend(app, Duration::from_millis(1200));
        }
    }

    pub fn on_minimized(&self, app: &AppHandle) {
        if self.quitting.load(Ordering::SeqCst) {
            return;
        }
        if self.minimized.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(win) = app.get_webview_window("main") {
            self.mark_webview_inactive(&win);
        }
        if !self.is_suspended.load(Ordering::SeqCst) {
            self.schedule_suspend(app, Duration::from_millis(1200));
        }
    }

    pub fn on_unminimized(&self, app: &AppHandle, latest_state: Option<PlayerState>) {
        if !self.minimized.swap(false, Ordering::SeqCst) {
            return;
        }
        // If hidden to tray (e.g., WM_CLOSE while minimized triggers win.hide() which clears WS_MINIMIZE),
        // stay inactive/suspended until explicitly restored from tray or single-instance.
        if self.hidden_in_tray.load(Ordering::SeqCst) || self.quitting.load(Ordering::SeqCst) {
            return;
        }
        self.suspend_gen.fetch_add(1, Ordering::SeqCst);
        let was_suspended = self.is_suspended.load(Ordering::SeqCst);
        if let Some(win) = app.get_webview_window("main") {
            self.resume_webview(&win, true);
            self.emit_latest_state(app, latest_state, was_suspended);
        }
    }

    fn emit_latest_state(
        &self,
        app: &AppHandle,
        latest_state: Option<PlayerState>,
        was_suspended: bool,
    ) {
        let Some(state) = latest_state else {
            return;
        };
        let _ = app.emit_to("main", "player:changed", &state);
        if was_suspended {
            let app_clone = app.clone();
            let ctrl = self.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_millis(60)).await;
                if !ctrl.is_inactive() && !ctrl.is_quitting() {
                    let _ = app_clone.emit_to("main", "player:changed", state);
                }
            });
        }
    }

    fn schedule_suspend(&self, app: &AppHandle, delay: Duration) {
        let gen = self.suspend_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let ctrl = self.clone();
        let app_handle = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(delay).await;
            if ctrl.suspend_gen.load(Ordering::SeqCst) != gen {
                return;
            }
            if !ctrl.is_inactive() || ctrl.quitting.load(Ordering::SeqCst) {
                return;
            }
            if let Some(win) = app_handle.get_webview_window("main") {
                ctrl.try_suspend_webview(&win);
            }
        });
    }

    #[cfg(windows)]
    fn mark_webview_inactive(&self, win: &WebviewWindow) {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
        };
        use windows_core::Interface;

        let ctrl = self.clone();
        let _ = win.with_webview(move |wv| unsafe {
            if !ctrl.is_inactive() || ctrl.is_quitting() {
                return;
            }
            let controller = wv.controller();
            let _ = controller.SetIsVisible(false);
            if let Ok(core) = controller.CoreWebView2() {
                if let Ok(core19) = core.cast::<ICoreWebView2_19>() {
                    let _ = core19
                        .SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW);
                }
            }
        });
    }

    #[cfg(not(windows))]
    fn mark_webview_inactive(&self, _win: &WebviewWindow) {}

    #[cfg(windows)]
    fn try_suspend_webview(&self, win: &WebviewWindow) {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            ICoreWebView2_13, ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
        };
        use webview2_com::TrySuspendCompletedHandler;
        use windows_core::Interface;

        let ctrl = self.clone();
        let _ = win.with_webview(move |wv| unsafe {
            if !ctrl.is_inactive() || ctrl.is_quitting() {
                return;
            }
            let controller = wv.controller();
            // WebView2 requires IsVisible == false before TrySuspend succeeds.
            let _ = controller.SetIsVisible(false);
            let Ok(core) = controller.CoreWebView2() else {
                return;
            };
            if let Ok(core19) = core.cast::<ICoreWebView2_19>() {
                let _ =
                    core19.SetMemoryUsageTargetLevel(COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW);
            }
            let Ok(core13) = core.cast::<ICoreWebView2_13>() else {
                return;
            };
            let ctrl_cb = ctrl.clone();
            let controller_cb = controller.clone();
            let core13_cb = core13.clone();
            let core_cb = core.clone();
            let handler = TrySuspendCompletedHandler::create(Box::new(
                move |hr, is_successful| {
                    if hr.is_ok() && is_successful {
                        if ctrl_cb.is_inactive() && !ctrl_cb.is_quitting() {
                            ctrl_cb.is_suspended.store(true, Ordering::SeqCst);
                            log::info!("Main WebView2 suspended for low-RAM/CPU background playback");
                        } else {
                            // Window became active while TrySuspend was in flight — immediately resume!
                            let _ = core13_cb.Resume();
                            if let Ok(core19) = core_cb.cast::<ICoreWebView2_19>() {
                                let _ = core19.SetMemoryUsageTargetLevel(
                                    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
                                );
                            }
                            let _ = controller_cb.SetIsVisible(true);
                            ctrl_cb.is_suspended.store(false, Ordering::SeqCst);
                        }
                    }
                    Ok(())
                },
            ));
            let _ = core13.TrySuspend(&handler);
        });
    }

    #[cfg(not(windows))]
    fn try_suspend_webview(&self, _win: &WebviewWindow) {}

    #[cfg(windows)]
    fn resume_webview(&self, win: &WebviewWindow, make_visible: bool) {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            ICoreWebView2_13, ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
            COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC,
        };
        use windows_core::Interface;

        let suspended_flag = self.is_suspended.clone();
        let _ = win.with_webview(move |wv| unsafe {
            let controller = wv.controller();
            if let Ok(core) = controller.CoreWebView2() {
                if let Ok(core13) = core.cast::<ICoreWebView2_13>() {
                    let _ = core13.Resume();
                }
                if make_visible {
                    if let Ok(core19) = core.cast::<ICoreWebView2_19>() {
                        let _ = core19.SetMemoryUsageTargetLevel(
                            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
                        );
                    }
                }
            }
            if make_visible {
                let _ = controller.SetIsVisible(true);
                let _ = controller.NotifyParentWindowPositionChanged();
                let _ = controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
            }
            suspended_flag.store(false, Ordering::SeqCst);
        });
    }

    #[cfg(not(windows))]
    fn resume_webview(&self, _win: &WebviewWindow, _make_visible: bool) {
        self.is_suspended.store(false, Ordering::SeqCst);
    }

    pub fn show_and_resume(&self, app: &AppHandle, latest_state: Option<PlayerState>) {
        self.suspend_gen.fetch_add(1, Ordering::SeqCst);
        self.hidden_in_tray.store(false, Ordering::SeqCst);
        self.minimized.store(false, Ordering::SeqCst);
        let was_suspended = self.is_suspended.load(Ordering::SeqCst);
        if let Some(win) = app.get_webview_window("main") {
            self.resume_webview(&win, true);
            let _ = win.unminimize();
            let _ = win.show();
            let _ = win.set_focus();
            self.emit_latest_state(app, latest_state, was_suspended);
        }
    }

    /// Delivers a critical event to the main WebView2. If the UI is minimized or hidden in tray,
    /// silently resumes the WebView2 without showing the window, delivers the event so React
    /// can advance the queue / handle errors / update localStorage / call `player:load`, and
    /// schedules re-suspension once settled.
    pub fn deliver_to_main<F>(&self, app: &AppHandle, emit: F)
    where
        F: FnOnce(&AppHandle) + Send + 'static,
    {
        if !self.is_inactive() {
            emit(app);
            return;
        }

        // Cancel any pending suspend so the UI stays awake while processing this event
        self.suspend_gen.fetch_add(1, Ordering::SeqCst);

        let was_suspended = self.is_suspended.load(Ordering::SeqCst);
        if was_suspended {
            if let Some(win) = app.get_webview_window("main") {
                self.resume_webview(&win, false);
            }
            let app_clone = app.clone();
            let ctrl = self.clone();
            tauri::async_runtime::spawn(async move {
                // Brief yield so WebView2 resumes script execution before event arrives
                tokio::time::sleep(Duration::from_millis(40)).await;
                emit(&app_clone);
                if ctrl.is_inactive() && !ctrl.is_quitting() {
                    let delay = if ctrl.currently_playing() {
                        Duration::from_millis(3500)
                    } else {
                        // Wait slightly longer in case React immediately calls player:load for next track
                        Duration::from_millis(4000)
                    };
                    ctrl.schedule_suspend(&app_clone, delay);
                }
            });
        } else {
            emit(app);
            if self.is_inactive() && !self.is_quitting() {
                self.schedule_suspend(app, Duration::from_millis(3500));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inactive_tracks_both_minimized_and_hidden_in_tray() {
        let ctrl = SuspendController::new();
        assert!(!ctrl.is_inactive());
        assert!(!ctrl.is_hidden());
        assert!(!ctrl.is_minimized());

        ctrl.minimized.store(true, Ordering::SeqCst);
        assert!(ctrl.is_inactive());
        assert!(ctrl.is_minimized());
        assert!(!ctrl.is_hidden());

        // Transitioning from minimized -> hidden in tray clears minimized while staying inactive.
        ctrl.hidden_in_tray.store(true, Ordering::SeqCst);
        ctrl.minimized.store(false, Ordering::SeqCst);
        assert!(ctrl.is_inactive());
        assert!(ctrl.is_hidden());
        assert!(!ctrl.is_minimized());

        // Clearing hidden_in_tray makes controller active again.
        ctrl.hidden_in_tray.store(false, Ordering::SeqCst);
        assert!(!ctrl.is_inactive());

        ctrl.mark_quitting();
        assert!(ctrl.is_quitting());
    }

    #[test]
    fn safe_external_url_returns_canonical_and_rejects_ports_and_control_chars() {
        assert_eq!(
            is_safe_external_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ").as_deref(),
            Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ")
        );
        assert_eq!(
            is_safe_external_url("https://music.youtube.com/playlist?list=PL123").as_deref(),
            Some("https://music.youtube.com/playlist?list=PL123")
        );
        assert_eq!(
            is_safe_external_url("https://lrclib.net/").as_deref(),
            Some("https://lrclib.net/")
        );

        // Non-default port, control chars, http scheme, credentials, and unknown hosts must be rejected.
        assert_eq!(is_safe_external_url("https://www.youtube.com:8443/watch"), None);
        assert_eq!(is_safe_external_url("https://www.youtube.com/watch\r\n"), None);
        assert_eq!(is_safe_external_url("https://www.youtube.com/\twatch"), None);
        assert_eq!(is_safe_external_url("https://www.youtube.com/\0watch"), None);
        assert_eq!(is_safe_external_url("http://www.youtube.com/watch"), None);
        assert_eq!(is_safe_external_url("https://user@www.youtube.com/watch"), None);
        assert_eq!(is_safe_external_url("https://evil.example.com/"), None);
    }

    #[test]
    fn safe_external_url_allows_melodesk_github_repo_and_rejects_other_github_paths() {
        assert_eq!(
            is_safe_external_url("https://github.com/maynut02/MeloDesk").as_deref(),
            Some("https://github.com/maynut02/MeloDesk")
        );
        assert_eq!(
            is_safe_external_url("https://github.com/maynut02/MeloDesk/").as_deref(),
            Some("https://github.com/maynut02/MeloDesk/")
        );
        assert_eq!(
            is_safe_external_url("https://github.com/maynut02/MeloDesk/releases").as_deref(),
            Some("https://github.com/maynut02/MeloDesk/releases")
        );
        assert_eq!(
            is_safe_external_url("https://github.com/maynut02/MeloDesk/releases/tag/v0.2.0")
                .as_deref(),
            Some("https://github.com/maynut02/MeloDesk/releases/tag/v0.2.0")
        );
        assert_eq!(
            is_safe_external_url("https://github.com/maynut02/melodesk/issues").as_deref(),
            Some("https://github.com/maynut02/melodesk/issues")
        );

        // Other GitHub repositories, prefix lookalikes, traversal, and non-HTTPS must be rejected.
        assert_eq!(is_safe_external_url("https://github.com/"), None);
        assert_eq!(is_safe_external_url("https://github.com/maynut02"), None);
        assert_eq!(is_safe_external_url("https://github.com/maynut02/other"), None);
        assert_eq!(is_safe_external_url("https://github.com/other/MeloDesk"), None);
        assert_eq!(
            is_safe_external_url("https://github.com/maynut02/MeloDesk-evil"),
            None
        );
        assert_eq!(
            is_safe_external_url("https://github.com/maynut02/MeloDesk/../other"),
            None
        );
        assert_eq!(
            is_safe_external_url("https://github.com/maynut02/MeloDesk/%2e%2e/other"),
            None
        );
        assert_eq!(
            is_safe_external_url("https://github.com/maynut02/MeloDesk/releases%2f.."),
            None
        );
        assert_eq!(
            is_safe_external_url("http://github.com/maynut02/MeloDesk"),
            None
        );
        assert_eq!(
            is_safe_external_url("https://github.com:4430/maynut02/MeloDesk"),
            None
        );
        assert_eq!(
            is_safe_external_url("https://evil-github.com/maynut02/MeloDesk"),
            None
        );
    }
}
