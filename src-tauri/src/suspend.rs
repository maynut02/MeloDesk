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
        if seg == ".."
            || seg == "."
            || lower.contains("%2e")
            || lower.contains("%2f")
            || lower.contains("%5c")
            || lower.contains("%00")
        {
            return false;
        }
    }
    true
}

pub(crate) fn is_safe_external_url(raw: &str) -> Option<String> {
    if raw.bytes().any(|b| b.is_ascii_control() || b == b'\\') {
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
    let is_github = host.eq_ignore_ascii_case(GITHUB_HOST);
    if is_github {
        // Reject raw dot-segment traversal before Url::parse normalizes `/a/../b`.
        let raw_path = raw
            .split_once("://")
            .and_then(|(_, rest)| rest.find('/').map(|i| &rest[i..]))
            .unwrap_or("")
            .split(['?', '#'])
            .next()
            .unwrap_or("");
        if raw_path.split('/').any(|s| s == ".." || s == ".") {
            return None;
        }
    }
    let allowed = EXTERNAL_HOSTS.contains(&host)
        || (is_github && is_allowed_github_repo_path(url.path()));
    if !allowed {
        return None;
    }
    let canonical = url.as_str();
    if canonical.bytes().any(|b| b.is_ascii_control())
        || canonical.as_bytes().windows(3).any(|w| w == b"%00")
    {
        return None;
    }
    Some(canonical.to_string())
}

/// Validates a display DPI scale factor in the finite range `0.25..=16.0`, falling back to `1.0`.
pub(crate) fn sanitize_scale(scale: f64) -> f64 {
    if scale.is_finite() && (0.25..=16.0).contains(&scale) {
        scale
    } else {
        1.0
    }
}

/// Validates a display DPI scale factor as a finite `f32` in `0.25..=16.0`, falling back to `1.0`.
#[cfg(windows)]
pub(crate) fn sanitize_scale_f32(scale: f64) -> f32 {
    let s = scale as f32;
    if scale.is_finite() && s.is_finite() && (0.25..=16.0).contains(&s) {
        s
    } else {
        1.0
    }
}

/// Returns the monitor work area `(left, top, right, bottom)` in physical pixels for the monitor nearest `(x, y)`.
#[cfg(windows)]
pub(crate) fn monitor_work_area_for_point(x: i32, y: i32) -> Option<(i32, i32, i32, i32)> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };

    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            let r = info.rcWork;
            Some((r.left, r.top, r.right, r.bottom))
        } else {
            None
        }
    }
}

/// Raises a window to the topmost Z-order without moving/resizing it, optionally focusing it.
#[cfg(windows)]
pub(crate) fn raise_window_topmost(win: &WebviewWindow, focus: bool) {
    use windows::Win32::UI::WindowsAndMessaging::{
        SetForegroundWindow, SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    };

    if let Ok(hwnd) = win.hwnd() {
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            if focus {
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn raise_window_topmost(_win: &WebviewWindow, _focus: bool) {}

/// Returns `true` when the OS disables UI client-area animations (`SPI_GETCLIENTAREAANIMATION == 0`).
#[cfg(windows)]
pub(crate) fn os_prefers_reduced_motion() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };

    let mut enabled = windows_core::BOOL(1);
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut windows_core::BOOL).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    ok.is_ok() && !enabled.as_bool()
}

#[cfg(not(windows))]
pub(crate) fn os_prefers_reduced_motion() -> bool {
    false
}

/// Sets or clears `DWMWA_CLOAK` on an HWND so DWM hides the entire visual tree (including WebView2
/// DirectComposition and WinRT `HostBackdropBrush` visuals) while `WS_VISIBLE` remains set.
#[cfg(windows)]
pub(crate) fn set_hwnd_cloaked(hwnd: windows::Win32::Foundation::HWND, cloaked: bool) -> bool {
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CLOAK};
    use windows_core::BOOL;

    let val = BOOL::from(cloaked);
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            (&val as *const BOOL).cast(),
            std::mem::size_of::<BOOL>() as u32,
        )
        .is_ok()
    }
}

/// Disables or re-enables Windows DWM show/hide transition animations (`DWMWA_TRANSITIONS_FORCEDISABLED`)
/// so custom opacity fades never double-animate with OS DWM zoom/fade animations.
#[cfg(windows)]
pub(crate) fn set_hwnd_transitions_disabled(
    hwnd: windows::Win32::Foundation::HWND,
    disabled: bool,
) -> bool {
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED};
    use windows_core::BOOL;

    let val = BOOL::from(disabled);
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            (&val as *const BOOL).cast(),
            std::mem::size_of::<BOOL>() as u32,
        )
        .is_ok()
    }
}

/// Updates whole-window DWM alpha on an already-`WS_EX_LAYERED` standard HWND (`LWA_ALPHA`).
/// Non-blocking Win32k syscall — safe to invoke from a vsync `DwmFlush()` thread.
#[cfg(windows)]
pub(crate) fn set_hwnd_layered_alpha(hwnd: windows::Win32::Foundation::HWND, alpha: u8) -> bool {
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::UI::WindowsAndMessaging::{SetLayeredWindowAttributes, LWA_ALPHA};

    unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA).is_ok() }
}

/// Ensures `WS_EX_LAYERED` is enabled on a standard (non-`WS_EX_NOREDIRECTIONBITMAP`) HWND on its
/// owning UI thread, returning the active alpha (reading existing layered alpha if already layered,
/// or atomically initializing to `fallback_alpha` before returning to the message loop).
#[cfg(windows)]
pub(crate) fn ensure_hwnd_layered_alpha_on_ui_thread(
    hwnd: windows::Win32::Foundation::HWND,
    fallback_alpha: u8,
) -> u8 {
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetLayeredWindowAttributes, GetWindowLongW, SetLayeredWindowAttributes, SetWindowLongW,
        GWL_EXSTYLE, LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, WS_EX_LAYERED,
    };

    unsafe {
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex & WS_EX_LAYERED.0) != 0 {
            let mut key = COLORREF(0);
            let mut alpha = fallback_alpha;
            let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
            if GetLayeredWindowAttributes(
                hwnd,
                Some(&mut key),
                Some(&mut alpha),
                Some(&mut flags),
            )
            .is_ok()
                && (flags.0 & LWA_ALPHA.0) != 0
            {
                return alpha;
            }
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), fallback_alpha, LWA_ALPHA);
            return fallback_alpha;
        }
        SetWindowLongW(hwnd, GWL_EXSTYLE, (ex | WS_EX_LAYERED.0) as i32);
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), fallback_alpha, LWA_ALPHA);
        fallback_alpha
    }
}

/// Cleanly restores a standard HWND back to settled native state on its owning UI thread:
/// clears `DWMWA_CLOAK`, removes `WS_EX_LAYERED` (raising alpha to 255 first if visible so DWM
/// hands off seamlessly to DirectComposition without a synchronous repaint stall), and re-enables
/// DWM transitions.
#[cfg(windows)]
pub(crate) fn restore_hwnd_settled_on_ui_thread(hwnd: windows::Win32::Foundation::HWND) {
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongW, IsWindow, IsWindowVisible, SetLayeredWindowAttributes, SetWindowLongW,
        GWL_EXSTYLE, LWA_ALPHA, WS_EX_LAYERED,
    };

    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return;
        }
        let _ = set_hwnd_cloaked(hwnd, false);
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex & WS_EX_LAYERED.0) != 0 {
            if IsWindowVisible(hwnd).as_bool() {
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            }
            SetWindowLongW(hwnd, GWL_EXSTYLE, (ex & !WS_EX_LAYERED.0) as i32);
        }
        let _ = set_hwnd_transitions_disabled(hwnd, false);
    }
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

/// Configures a transparent auxiliary app WebView2 (`tray.html`, `mini.html`, `mini-queue.html`):
/// sets transparent background, applies common hardening, blocks new windows, restricts top-level
/// navigation to `allowed_path`, and wires `ProcessFailed`.
#[cfg(windows)]
pub(crate) fn configure_transparent_app_webview(
    win: &WebviewWindow,
    allowed_path: &'static str,
    on_process_failed: impl Fn() + Send + Sync + 'static,
) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2Controller2, ICoreWebView2NavigationStartingEventArgs,
        ICoreWebView2NewWindowRequestedEventArgs, COREWEBVIEW2_COLOR,
    };
    use webview2_com::{
        NavigationStartingEventHandler, NewWindowRequestedEventHandler, ProcessFailedEventHandler,
    };
    use windows_core::{Interface, PWSTR};

    let _ = win.with_webview(move |wv| unsafe {
        let controller = wv.controller();
        if let Ok(c2) = controller.cast::<ICoreWebView2Controller2>() {
            let _ = c2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                A: 0,
                R: 0,
                G: 0,
                B: 0,
            });
        }
        let Ok(core) = controller.CoreWebView2() else {
            return;
        };
        harden_core_webview2(&core);
        let mut nt = 0i64;
        let _ = core.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(
                move |_, args: Option<ICoreWebView2NewWindowRequestedEventArgs>| {
                    if let Some(args) = args {
                        let _ = args.SetHandled(true);
                    }
                    Ok(())
                },
            )),
            &mut nt,
        );
        let mut nav_token = 0i64;
        let _ = core.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(
                move |_, args: Option<ICoreWebView2NavigationStartingEventArgs>| {
                    if let Some(args) = args {
                        let mut uri_ptr = PWSTR::null();
                        if args.Uri(&mut uri_ptr).is_ok() {
                            let uri = webview2_com::take_pwstr(uri_ptr);
                            if !crate::is_allowed_app_page_navigation(&uri, allowed_path) {
                                let _ = args.SetCancel(true);
                            }
                        }
                    }
                    Ok(())
                },
            )),
            &mut nav_token,
        );
        let mut pf_token = 0i64;
        let _ = core.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, _| {
                on_process_failed();
                Ok(())
            })),
            &mut pf_token,
        );
    });
}

#[cfg(windows)]
unsafe fn set_memory_target_level(
    core: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2,
    low: bool,
) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2_19, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
    };
    use windows_core::Interface;

    if let Ok(core19) = core.cast::<ICoreWebView2_19>() {
        let level = if low {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
        } else {
            COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
        };
        let _ = core19.SetMemoryUsageTargetLevel(level);
    }
}

#[tauri::command]
pub(crate) fn window_set_idle(window: WebviewWindow, idle: bool) {
    #[cfg(windows)]
    if matches!(window.label(), "main" | crate::MINI_WINDOW_LABEL) {
        let _ = window.with_webview(move |wv| unsafe {
            let controller = wv.controller();
            let mut visible = windows::core::BOOL::default();
            if controller.IsVisible(&mut visible).is_ok() && visible.as_bool() {
                if let Ok(core) = controller.CoreWebView2() {
                    set_memory_target_level(&core, idle);
                }
            }
        });
    }
    #[cfg(not(windows))]
    let _ = (window, idle);
}

/// Shared WebView2 helper: hides controller and lowers memory target when `should_inactivate()` holds.
#[cfg(windows)]
pub(crate) fn mark_webview_inactive_if(
    win: &WebviewWindow,
    should_inactivate: impl Fn() -> bool + Send + 'static,
) {
    let _ = win.with_webview(move |wv| unsafe {
        if !should_inactivate() {
            return;
        }
        let controller = wv.controller();
        let _ = controller.SetIsVisible(false);
        if let Ok(core) = controller.CoreWebView2() {
            set_memory_target_level(&core, true);
        }
    });
}

#[cfg(not(windows))]
pub(crate) fn mark_webview_inactive_if(_: &WebviewWindow, _: impl Fn() -> bool + Send + 'static) {}

/// A restore can race even the completion callback. Never leave a stale controller frozen.
#[cfg(windows)]
fn try_suspend_webview_guarded(win: &WebviewWindow, ctrl: SuspendController, gen: u64) {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_3;
    use webview2_com::TrySuspendCompletedHandler;
    use windows_core::Interface;

    let _ = win.with_webview(move |wv| unsafe {
        if !ctrl.can_suspend_for_gen(gen) {
            return;
        }
        let controller = wv.controller();
        // WebView2 requires IsVisible == false before TrySuspend succeeds.
        let _ = controller.SetIsVisible(false);
        let Ok(core) = controller.CoreWebView2() else {
            return;
        };
        set_memory_target_level(&core, true);
        let Ok(core3) = core.cast::<ICoreWebView2_3>() else {
            return;
        };
        let resume = core3.clone();
        let handler = TrySuspendCompletedHandler::create(Box::new(move |hr, is_successful| {
            if hr.is_ok() && is_successful {
                let current = ctrl.can_suspend_for_gen(gen);
                ctrl.is_suspended.store(current, Ordering::SeqCst);
                if !current && !ctrl.is_quitting() {
                    let _ = resume.Resume();
                    if !ctrl.is_inactive() {
                        set_memory_target_level(&core, false);
                        let _ = controller.SetIsVisible(true);
                    }
                }
            }
            Ok(())
        }));
        let _ = core3.TrySuspend(&handler);
    });
}

#[cfg(not(windows))]
fn try_suspend_webview_guarded(_: &WebviewWindow, _: SuspendController, _: u64) {}

pub(crate) fn reactivate_webview(
    win: &WebviewWindow,
    after: impl FnOnce() + Send + 'static,
) -> bool {
    resume_webview_with(win, true, false, after)
}

#[cfg(windows)]
fn resume_webview_with(
    win: &WebviewWindow,
    make_visible: bool,
    focus: bool,
    after: impl FnOnce() + Send + 'static,
) -> bool {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2_3, COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC,
    };
    use windows_core::Interface;

    win.with_webview(move |wv| unsafe {
        let controller = wv.controller();
        if let Ok(core) = controller.CoreWebView2() {
            if let Ok(core3) = core.cast::<ICoreWebView2_3>() {
                let _ = core3.Resume();
            }
            if make_visible {
                set_memory_target_level(&core, false);
            }
        }
        if make_visible {
            let _ = controller.SetIsVisible(true);
            let _ = controller.NotifyParentWindowPositionChanged();
            if focus {
                let _ = controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
            }
        }
        after();
    })
    .is_ok()
}

#[cfg(not(windows))]
fn resume_webview_with(
    _: &WebviewWindow,
    _: bool,
    _: bool,
    after: impl FnOnce() + Send + 'static,
) -> bool {
    after();
    true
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

/// Minimized windows retain a suspended view for the taskbar. When hidden for
/// tray or mini playback, transfer a settled queue to Rust and drop the view.
/// Pending work, unsaved UI and unsupported views use ordinary suspension.
#[derive(Clone)]
pub struct SuspendController {
    hidden_in_tray: Arc<AtomicBool>,
    minimized: Arc<AtomicBool>,
    is_suspended: Arc<AtomicBool>,
    quitting: Arc<AtomicBool>,
    suspend_gen: Arc<AtomicU64>,
    main_fade_gen: Arc<AtomicU64>,
    main_layered_active: Arc<AtomicBool>,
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
            main_fade_gen: Arc::new(AtomicU64::new(0)),
            main_layered_active: Arc::new(AtomicBool::new(false)),
            is_playing_fn: Arc::new(std::sync::RwLock::new(None)),
        }
    }

    pub(crate) fn next_main_fade_gen(&self) -> u64 {
        self.main_fade_gen.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub(crate) fn current_main_fade_gen(&self) -> u64 {
        self.main_fade_gen.load(Ordering::SeqCst)
    }

    pub(crate) fn cancel_main_fade(&self) -> u64 {
        self.main_fade_gen.fetch_add(1, Ordering::SeqCst) + 1
    }

    #[cfg(any(windows, test))]
    pub(crate) fn set_main_layered_active(&self, active: bool) {
        self.main_layered_active.store(active, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn is_main_layered_active(&self) -> bool {
        self.main_layered_active.load(Ordering::SeqCst)
    }

    pub(crate) fn restore_main_window_settled_on_ui_thread(&self, win: &WebviewWindow) {
        if !self.main_layered_active.swap(false, Ordering::SeqCst) {
            return;
        }
        #[cfg(windows)]
        if let Ok(hwnd) = win.hwnd() {
            restore_hwnd_settled_on_ui_thread(hwnd);
        }
        #[cfg(not(windows))]
        let _ = win;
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
        self.main_fade_gen.fetch_add(1, Ordering::SeqCst);
    }

    pub fn is_quitting(&self) -> bool {
        self.quitting.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub fn is_hidden(&self) -> bool {
        self.hidden_in_tray.load(Ordering::SeqCst)
    }

    pub fn is_minimized(&self) -> bool {
        self.minimized.load(Ordering::SeqCst)
    }

    fn is_inactive(&self) -> bool {
        self.hidden_in_tray.load(Ordering::SeqCst) || self.minimized.load(Ordering::SeqCst)
    }

    fn can_suspend_for_gen(&self, gen: u64) -> bool {
        self.suspend_gen.load(Ordering::SeqCst) == gen && self.is_inactive() && !self.is_quitting()
    }

    pub fn is_suspended(&self) -> bool {
        self.is_suspended.load(Ordering::SeqCst)
    }

    pub fn hide_and_schedule_suspend(&self, app: &AppHandle) {
        if self.quitting.load(Ordering::SeqCst) {
            return;
        }
        self.cancel_main_fade();
        self.hidden_in_tray.store(true, Ordering::SeqCst);
        if let Some(win) = app.get_webview_window("main") {
            self.mark_webview_inactive(&win);
            let ctrl_ui = self.clone();
            let win_ui = win.clone();
            let _ = app.run_on_main_thread(move || {
                let _ = win_ui.hide();
                ctrl_ui.restore_main_window_settled_on_ui_thread(&win_ui);
            });
        }
        if !self.is_suspended.load(Ordering::SeqCst) {
            self.schedule_suspend(app, Duration::from_millis(1200));
        }
    }

    /// Completes hiding `main` after an animated fade-out reaches `alpha = 0` on the owning UI thread,
    /// keeping `DWMWA_TRANSITIONS_FORCEDISABLED` enabled across `SW_HIDE`, then immediately stripping
    /// `WS_EX_LAYERED` and restoring transitions while hidden so `main` can never remain stuck invisible.
    #[cfg(windows)]
    pub(crate) fn hide_after_fade_on_ui_thread(
        &self,
        app: &AppHandle,
        win: &WebviewWindow,
        fade_gen: u64,
    ) -> bool {
        if self.quitting.load(Ordering::SeqCst) || self.current_main_fade_gen() != fade_gen {
            return false;
        }
        self.hidden_in_tray.store(true, Ordering::SeqCst);
        self.mark_webview_inactive(win);
        if let Ok(hwnd) = win.hwnd() {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::SW_HIDE,
                );
            }
            restore_hwnd_settled_on_ui_thread(hwnd);
        } else {
            let _ = win.hide();
        }
        self.main_layered_active.store(false, Ordering::SeqCst);
        if !self.is_suspended.load(Ordering::SeqCst) {
            self.schedule_suspend(app, Duration::from_millis(1200));
        }
        true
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
        self.cancel_main_fade();
        self.suspend_gen.fetch_add(1, Ordering::SeqCst);
        let was_suspended = self.is_suspended.load(Ordering::SeqCst);
        if let Some(win) = app.get_webview_window("main") {
            self.resume_webview(&win, true);
            if self.main_layered_active.load(Ordering::SeqCst) {
                let ctrl_ui = self.clone();
                let win_ui = win.clone();
                let _ = app.run_on_main_thread(move || {
                    ctrl_ui.restore_main_window_settled_on_ui_thread(&win_ui);
                });
            }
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
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let release = cfg!(windows) && ctrl.hidden_in_tray.load(Ordering::SeqCst);
            // A quick close/reopen or Alt+M reversal should use the warm document.
            tokio::time::sleep(if release { delay.max(Duration::from_secs(4)) } else { delay }).await;
            if !ctrl.can_suspend_for_gen(gen) {
                return;
            }
            let Some(win) = app.get_webview_window("main") else { return };
            if !release {
                try_suspend_webview_guarded(&win, ctrl, gen);
                return;
            }
            let (tx, mut rx) = tokio::sync::mpsc::channel(1);
            let _ = win.eval_with_callback("window.__MELODESK_CHECKPOINT__?.()", move |json| {
                let _ = tx.try_send(json);
            });
            let checkpoint = match tokio::time::timeout(Duration::from_secs(1), rx.recv()).await {
                Ok(Some(json)) => serde_json::from_str(&json).ok(),
                _ => None,
            };
            let target = app.clone();
            let _ = app.run_on_main_thread(move || {
                if !ctrl.can_suspend_for_gen(gen) {
                    return;
                }
                let state = target.state::<crate::ipc::AppState>();
                if let Some(data) = checkpoint {
                    if state.background.park(&target, data, &state.player.state()) {
                        ctrl.is_suspended.store(true, Ordering::SeqCst);
                        return;
                    }
                }
                try_suspend_webview_guarded(&win, ctrl, gen);
            });
        });
    }

    fn mark_webview_inactive(&self, win: &WebviewWindow) {
        let ctrl = self.clone();
        mark_webview_inactive_if(win, move || ctrl.is_inactive() && !ctrl.is_quitting());
    }

    fn resume_webview(&self, win: &WebviewWindow, make_visible: bool) {
        let suspended = self.is_suspended.clone();
        let _ = resume_webview_with(win, make_visible, make_visible, move || {
            suspended.store(false, Ordering::SeqCst);
        });
    }

    pub(crate) async fn ensure_main_view(&self, app: &AppHandle) -> bool {
        self.suspend_gen.fetch_add(1, Ordering::SeqCst);
        !self.is_quitting() && app.state::<crate::ipc::AppState>().background.ensure_view(app).await
            && !self.is_quitting()
    }

    pub fn show_and_resume(&self, app: &AppHandle, latest_state: Option<PlayerState>) {
        self.cancel_main_fade();
        self.suspend_gen.fetch_add(1, Ordering::SeqCst);
        if app.state::<crate::ipc::AppState>().background.parked() {
            let ctrl = self.clone();
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                if ctrl.ensure_main_view(&app).await {
                    let was_suspended = ctrl.prepare_resume_main_sync(&app).await;
                    let latest = app.state::<crate::ipc::AppState>().player.state();
                    ctrl.finish_show_main(&app, Some(latest), was_suspended);
                }
            });
            return;
        }
        self.hidden_in_tray.store(false, Ordering::SeqCst);
        self.minimized.store(false, Ordering::SeqCst);
        let was_suspended = self.is_suspended.load(Ordering::SeqCst);
        if let Some(win) = app.get_webview_window("main") {
            self.resume_webview(&win, true);
            let ctrl_ui = self.clone();
            let win_ui = win.clone();
            let _ = app.run_on_main_thread(move || {
                ctrl_ui.restore_main_window_settled_on_ui_thread(&win_ui);
                let _ = win_ui.unminimize();
                let _ = win_ui.show();
                let _ = win_ui.set_focus();
            });
            self.emit_latest_state(app, latest_state, was_suspended);
        }
    }

    /// Pushes the latest player snapshot to `main`, scheduling a 60ms follow-up when waking from suspend.
    pub(crate) fn emit_main_player_state(
        &self,
        app: &AppHandle,
        latest_state: Option<PlayerState>,
        was_suspended: bool,
    ) {
        self.emit_latest_state(app, latest_state, was_suspended);
    }

    /// Pre-resumes the hidden main WebView2 synchronously before showing `main`, so returning from
    /// mini mode never reveals a stale or blank frame while WebView2 wakes from `TrySuspend()`.
    pub async fn prepare_resume_main_sync(&self, app: &AppHandle) -> bool {
        self.suspend_gen.fetch_add(1, Ordering::SeqCst);
        self.hidden_in_tray.store(false, Ordering::SeqCst);
        self.minimized.store(false, Ordering::SeqCst);
        let was_suspended = self.is_suspended.load(Ordering::SeqCst);
        if let Some(win) = app.get_webview_window("main") {
            let (tx, rx) = tokio::sync::oneshot::channel::<()>();
            let suspended = self.is_suspended.clone();
            if reactivate_webview(&win, move || {
                suspended.store(false, Ordering::SeqCst);
                let _ = tx.send(());
            }) {
                let _ = tokio::time::timeout(Duration::from_millis(150), rx).await;
            }
            if was_suspended {
                tokio::time::sleep(Duration::from_millis(16)).await;
            }
        }
        was_suspended
    }

    /// Completes showing & focusing `main` immediately (reduced-motion / fallback path) after `prepare_resume_main_sync`.
    pub fn finish_show_main(
        &self,
        app: &AppHandle,
        latest_state: Option<PlayerState>,
        was_suspended: bool,
    ) {
        self.cancel_main_fade();
        if let Some(win) = app.get_webview_window("main") {
            let ctrl_ui = self.clone();
            let win_ui = win.clone();
            let _ = app.run_on_main_thread(move || {
                ctrl_ui.restore_main_window_settled_on_ui_thread(&win_ui);
                let _ = win_ui.unminimize();
                let _ = win_ui.show();
                let _ = win_ui.set_focus();
            });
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

        // Transport has its own native path; a new view queries account, error
        // and AirPlay state on mount, so none of those should recreate a browser.
        if app.state::<crate::ipc::AppState>().background.parked() {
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
pub(crate) mod prop_bridge {
    use super::*;

    /// Exercises B51 (`is_inactive == minimized || hidden_in_tray`) and BE-13 (`suspend_gen`
    /// generation guard invalidating in-flight `TrySuspend` on concurrent wakeup).
    pub(crate) fn run_suspend_state_machine(ops: &[u8]) -> Result<(), String> {
        let ctrl = SuspendController::new();
        let mut exp_min = false;
        let mut exp_hid = false;
        let mut exp_quit = false;
        let mut cur_gen = 0u64;
        let mut inflight_gen: Option<u64> = None;

        for &op in ops {
            match op % 6 {
                0 => {
                    exp_min = true;
                    ctrl.minimized.store(true, Ordering::SeqCst);
                }
                1 => {
                    exp_min = false;
                    ctrl.minimized.store(false, Ordering::SeqCst);
                }
                2 => {
                    exp_hid = true;
                    ctrl.hidden_in_tray.store(true, Ordering::SeqCst);
                }
                3 => {
                    exp_hid = false;
                    ctrl.hidden_in_tray.store(false, Ordering::SeqCst);
                }
                4 => {
                    // Schedule TrySuspend with fresh gen token
                    cur_gen = ctrl.suspend_gen.fetch_add(1, Ordering::SeqCst) + 1;
                    inflight_gen = Some(cur_gen);
                }
                _ => {
                    // Simulate deliver_to_main wakeup bumping suspend_gen while TrySuspend is in flight
                    cur_gen = ctrl.suspend_gen.fetch_add(1, Ordering::SeqCst) + 1;
                    if let Some(ig) = inflight_gen {
                        if ig != cur_gen && ctrl.can_suspend_for_gen(ig) {
                            return Err("BE-13: stale TrySuspend gen still allowed after wakeup".into());
                        }
                    }
                }
            }
            // B51 invariant: is_inactive() == (minimized || hidden_in_tray)
            if ctrl.is_inactive() != (exp_min || exp_hid) {
                return Err(format!(
                    "B51: is_inactive()={} != (min={exp_min} || hid={exp_hid})",
                    ctrl.is_inactive()
                ));
            }
            if let Some(ig) = inflight_gen {
                let expected_can = (exp_min || exp_hid) && !exp_quit && ig == cur_gen;
                if ctrl.can_suspend_for_gen(ig) != expected_can {
                    return Err("BE-13: can_suspend_for_gen disagreed with model".into());
                }
            }
        }
        exp_quit = true;
        ctrl.mark_quitting();
        if ctrl.can_suspend_for_gen(cur_gen) {
            return Err("BE-13: suspend allowed after mark_quitting".into());
        }
        let _ = exp_quit;
        Ok(())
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
        // Backslash traversal, raw dot-segments, and NUL-encoded segments must be rejected (BE-08).
        assert_eq!(
            is_safe_external_url("https://github.com/maynut02/MeloDesk/releases\\..\\evil"),
            None
        );
        assert_eq!(
            is_safe_external_url("https://github.com/other/repo/../../maynut02/MeloDesk"),
            None
        );
        assert_eq!(
            is_safe_external_url("https://github.com/maynut02/MeloDesk/releases%00"),
            None
        );
        assert_eq!(
            is_safe_external_url("https://www.youtube.com/watch?v=abc%00"),
            None
        );
        assert_eq!(
            is_safe_external_url("https://www.youtube.com\\@evil.com/"),
            None
        );
    }

    #[test]
    fn suspend_gen_invalidates_inflight_suspend_on_concurrent_wakeup_be13() {
        let ctrl = SuspendController::new();
        ctrl.minimized.store(true, Ordering::SeqCst);
        let gen = ctrl.suspend_gen.fetch_add(1, Ordering::SeqCst) + 1;
        assert!(ctrl.can_suspend_for_gen(gen));

        // Simulate deliver_to_main bumping suspend_gen while minimized and TrySuspend is in flight:
        // even though the window is STILL inactive, the stale generation token MUST NOT suspend!
        ctrl.suspend_gen.fetch_add(1, Ordering::SeqCst);
        assert!(ctrl.is_inactive());
        assert!(!ctrl.can_suspend_for_gen(gen));
    }

    #[test]
    fn sanitize_scale_rejects_non_finite_and_out_of_range_values() {
        assert_eq!(sanitize_scale(1.25), 1.25);
        assert_eq!(sanitize_scale(0.0), 1.0);
        assert_eq!(sanitize_scale(-1.0), 1.0);
        assert_eq!(sanitize_scale(f64::NAN), 1.0);
        assert_eq!(sanitize_scale(f64::INFINITY), 1.0);
        assert_eq!(sanitize_scale(1e10), 1.0);
        assert_eq!(sanitize_scale(1e-45), 1.0);
        #[cfg(windows)]
        {
            assert_eq!(sanitize_scale_f32(1.5), 1.5);
            assert_eq!(sanitize_scale_f32(1e-45), 1.0);
            assert_eq!(sanitize_scale_f32(1e300), 1.0);
            assert_eq!(sanitize_scale_f32(f64::NAN), 1.0);
        }
    }

    #[test]
    fn main_fade_generation_cancels_on_cancel_and_mark_quitting() {
        let ctrl = SuspendController::new();
        assert_eq!(ctrl.current_main_fade_gen(), 0);
        assert!(!ctrl.is_main_layered_active());

        let g1 = ctrl.next_main_fade_gen();
        assert_eq!(g1, 1);
        assert_eq!(ctrl.current_main_fade_gen(), 1);
        ctrl.set_main_layered_active(true);
        assert!(ctrl.is_main_layered_active());

        let g2 = ctrl.cancel_main_fade();
        assert_eq!(g2, 2);
        assert_ne!(ctrl.current_main_fade_gen(), g1);

        ctrl.mark_quitting();
        assert!(ctrl.is_quitting());
        assert_eq!(ctrl.current_main_fade_gen(), 3);
    }

    #[cfg(windows)]
    #[test]
    fn windows_hwnd_layered_cloak_maximize_and_iconic_restoration_invariants() {
        use windows::Win32::Graphics::Dwm::{
            DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_CLOAKED,
            DWMWA_FORCE_ICONIC_REPRESENTATION, DWMWA_HAS_ICONIC_BITMAP,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, GetWindowLongW, IsWindowVisible, IsZoomed, ShowWindow,
            GWL_EXSTYLE, SW_HIDE, SW_SHOW, SW_SHOWMAXIMIZED, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
            WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_THICKFRAME,
        };
        use windows_core::{w, BOOL, PCWSTR};

        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                PCWSTR::null(),
                WS_POPUP | WS_THICKFRAME | WS_MAXIMIZEBOX | WS_MINIMIZEBOX,
                100,
                100,
                640,
                480,
                None,
                None,
                None,
                None,
            )
            .expect("CreateWindowExW for main window fade invariant test");

            assert!(set_hwnd_transitions_disabled(hwnd, true));
            let _ = ShowWindow(hwnd, SW_SHOWMAXIMIZED);
            assert!(IsZoomed(hwnd).as_bool());
            assert!(IsWindowVisible(hwnd).as_bool());

            // Cloak & uncloak while visible.
            assert!(set_hwnd_cloaked(hwnd, true));
            let mut cloaked = 0u32;
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                (&mut cloaked as *mut u32).cast(),
                std::mem::size_of::<u32>() as u32,
            )
            .expect("DwmGetWindowAttribute(DWMWA_CLOAKED)");
            assert_ne!(cloaked, 0);
            assert!(set_hwnd_cloaked(hwnd, false));
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                (&mut cloaked as *mut u32).cast(),
                std::mem::size_of::<u32>() as u32,
            )
            .expect("DwmGetWindowAttribute(DWMWA_CLOAKED)");
            assert_eq!(cloaked, 0);

            // Fade-out cycle: initialize layered at 255 -> step to 128 -> verify live alpha readback -> 0 -> SW_HIDE -> settle.
            assert_eq!(ensure_hwnd_layered_alpha_on_ui_thread(hwnd, 255), 255);
            assert_ne!(
                (GetWindowLongW(hwnd, GWL_EXSTYLE) as u32) & WS_EX_LAYERED.0,
                0
            );
            assert!(set_hwnd_layered_alpha(hwnd, 128));
            assert_eq!(ensure_hwnd_layered_alpha_on_ui_thread(hwnd, 255), 128);
            assert!(set_hwnd_layered_alpha(hwnd, 0));
            let _ = ShowWindow(hwnd, SW_HIDE);
            restore_hwnd_settled_on_ui_thread(hwnd);
            assert_eq!(
                (GetWindowLongW(hwnd, GWL_EXSTYLE) as u32) & WS_EX_LAYERED.0,
                0
            );
            assert!(IsZoomed(hwnd).as_bool());
            assert!(!IsWindowVisible(hwnd).as_bool());

            // Fade-in cycle: arm layered at 0 -> SW_SHOW (preserves WS_MAXIMIZE!) -> 255 -> strip WS_EX_LAYERED.
            assert!(set_hwnd_transitions_disabled(hwnd, true));
            assert_eq!(ensure_hwnd_layered_alpha_on_ui_thread(hwnd, 0), 0);
            let _ = ShowWindow(hwnd, SW_SHOW);
            assert!(IsZoomed(hwnd).as_bool());
            assert!(IsWindowVisible(hwnd).as_bool());
            assert!(set_hwnd_layered_alpha(hwnd, 255));
            restore_hwnd_settled_on_ui_thread(hwnd);
            assert_eq!(
                (GetWindowLongW(hwnd, GWL_EXSTYLE) as u32) & WS_EX_LAYERED.0,
                0
            );
            assert!(IsZoomed(hwnd).as_bool());

            // Confirm taskbar.rs iconic DWM attributes remain 100% functional after layered round-trip.
            let enable = BOOL(1);
            let disable = BOOL(0);
            assert!(DwmSetWindowAttribute(
                hwnd,
                DWMWA_FORCE_ICONIC_REPRESENTATION,
                (&enable as *const BOOL).cast(),
                std::mem::size_of::<BOOL>() as u32,
            )
            .is_ok());
            assert!(DwmSetWindowAttribute(
                hwnd,
                DWMWA_HAS_ICONIC_BITMAP,
                (&enable as *const BOOL).cast(),
                std::mem::size_of::<BOOL>() as u32,
            )
            .is_ok());
            assert!(DwmSetWindowAttribute(
                hwnd,
                DWMWA_FORCE_ICONIC_REPRESENTATION,
                (&disable as *const BOOL).cast(),
                std::mem::size_of::<BOOL>() as u32,
            )
            .is_ok());
            assert!(DwmSetWindowAttribute(
                hwnd,
                DWMWA_HAS_ICONIC_BITMAP,
                (&disable as *const BOOL).cast(),
                std::mem::size_of::<BOOL>() as u32,
            )
            .is_ok());

            let _ = DestroyWindow(hwnd);
        }
    }
}
