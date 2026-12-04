use crate::audio::NativeAudioEngine;
use crate::models::PlayerKey;
use crate::suspend::SuspendController;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Position, Size, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder, WindowEvent,
};

pub const TRAY_MENU_LABEL: &str = "tray-menu";
const TRAY_MENU_LABEL_PREFIX: &str = "tray-menu-";
const TRAY_PLAYING_CHANGED_EVENT: &str = "tray:playingChanged";
const TRAY_OPEN_EVENT: &str = "tray:open";
const TRAY_HIDE_EVENT: &str = "tray:hide";
const TRAY_MENU_MARGIN: f64 = 16.0;
const EDGE_GAP: f64 = 8.0;
const MAX_SIZE: f64 = 800.0;
const DEFAULT_WIDTH: f64 = 304.0;
const DEFAULT_HEIGHT: f64 = 290.0;
const PREWARM_DELAY: Duration = Duration::from_millis(1600);
const TRAY_SUSPEND_DELAY: Duration = Duration::from_secs(5);
const OPEN_RETRY_DELAY: Duration = Duration::from_millis(35);
const OPEN_FALLBACK_DELAY: Duration = Duration::from_millis(80);

pub(crate) fn is_tray_window_label(label: &str) -> bool {
    label == TRAY_MENU_LABEL
        || label
            .strip_prefix(TRAY_MENU_LABEL_PREFIX)
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

#[derive(Clone, Copy, Debug)]
struct ScreenAnchor {
    /// Physical screen coordinates (Windows GetCursorPos)
    x: f64,
    y: f64,
}

#[derive(Clone, Copy, Debug)]
struct Placement {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[derive(Clone, Copy, Debug)]
struct PopupSize {
    width: f64,
    height: f64,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TrayOpenPayload {
    seq: u64,
    playing: bool,
}

struct TrayWindowSlot {
    label: Option<String>,
    building: bool,
    warmed: bool,
    last_size: PopupSize,
    recreate_counter: u64,
}

/// Manages a **single persistent, reusable** pre-warmed tray popup WebView2 (`tray-menu`).
///
/// Lifecycle:
/// - Pre-warmed lazily ~1.6s after startup on a background task (zero startup speed impact),
///   or fallback-created immediately if the user right-clicks before pre-warm finishes.
/// - Once loaded & sized (`tray_show`), stays hidden with `SetIsVisible(false)`,
///   `SetMemoryUsageTargetLevel(LOW)`, and cancellable `TrySuspend()` after 5s idle (~1–2 MB RAM, 0% CPU).
/// - On right-click: cancels suspend, resumes WebView2, emits `tray:open` (carrying live `playing`),
///   syncs `localStorage` track & exact size in React without stale-track flash, and reveals in <100 ms.
/// - On blur / Esc / `open`: hides & schedules 5s suspend instead of destroying.
/// - Only destroyed on app shutdown (`destroy()`) or recreated automatically if `ProcessFailed` crashes it.
type PlayingProvider = Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Clone)]
pub struct TrayController {
    anchor: Arc<Mutex<ScreenAnchor>>,
    open_seq: Arc<AtomicU64>,
    suspend_gen: Arc<AtomicU64>,
    want_open: Arc<AtomicBool>,
    shown: Arc<AtomicBool>,
    is_suspended: Arc<AtomicBool>,
    quitting: Arc<AtomicBool>,
    slot: Arc<Mutex<TrayWindowSlot>>,
    last_playing: Arc<AtomicBool>,
    playing_provider: Arc<RwLock<Option<PlayingProvider>>>,
}

impl Default for TrayController {
    fn default() -> Self {
        Self::new()
    }
}

impl TrayController {
    pub fn new() -> Self {
        Self {
            anchor: Arc::new(Mutex::new(ScreenAnchor { x: 0.0, y: 0.0 })),
            open_seq: Arc::new(AtomicU64::new(0)),
            suspend_gen: Arc::new(AtomicU64::new(0)),
            want_open: Arc::new(AtomicBool::new(false)),
            shown: Arc::new(AtomicBool::new(false)),
            is_suspended: Arc::new(AtomicBool::new(false)),
            quitting: Arc::new(AtomicBool::new(false)),
            slot: Arc::new(Mutex::new(TrayWindowSlot {
                label: None,
                building: false,
                warmed: false,
                last_size: PopupSize {
                    width: DEFAULT_WIDTH,
                    height: DEFAULT_HEIGHT,
                },
                recreate_counter: 0,
            })),
            last_playing: Arc::new(AtomicBool::new(false)),
            playing_provider: Arc::new(RwLock::new(None)),
        }
    }

    fn lock_slot(&self) -> std::sync::MutexGuard<'_, TrayWindowSlot> {
        self.slot.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock_anchor(&self) -> std::sync::MutexGuard<'_, ScreenAnchor> {
        self.anchor.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_playing_provider(&self, provider: PlayingProvider) {
        *self
            .playing_provider
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(provider);
    }

    fn current_playing(&self) -> bool {
        if let Some(f) = self
            .playing_provider
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let live = f();
            self.last_playing.store(live, Ordering::Relaxed);
            return live;
        }
        self.last_playing.load(Ordering::Relaxed)
    }

    fn is_active_window(&self, label: &str) -> bool {
        self.lock_slot().label.as_deref() == Some(label)
    }

    pub fn setup(
        &self,
        app: &AppHandle,
        player: Arc<NativeAudioEngine>,
        suspend: SuspendController,
    ) -> tauri::Result<()> {
        let player_for_state = Arc::clone(&player);
        self.set_playing_provider(Arc::new(move || {
            player_for_state.state().status.is_playing()
        }));

        let icon = load_tray_icon(app)?;
        let tray_ctrl = self.clone();
        let app_handle = app.clone();

        TrayIconBuilder::with_id("main-tray")
            .icon(icon)
            .tooltip("MeloDesk")
            .on_tray_icon_event(move |_tray, event| match event {
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } => {
                    tray_ctrl.close(&app_handle);
                    let latest = Some(player.state());
                    let exited_mini = app_handle
                        .try_state::<crate::ipc::AppState>()
                        .is_some_and(|s| {
                            s.window_mode
                                .exit_mini_if_active(&app_handle, &suspend, latest.clone())
                        });
                    if !exited_mini {
                        suspend.show_and_resume(&app_handle, latest);
                    }
                }
                TrayIconEvent::Click {
                    button: MouseButton::Right,
                    button_state: MouseButtonState::Up,
                    position,
                    ..
                } => {
                    let anchor = current_cursor_pos().unwrap_or(ScreenAnchor {
                        x: position.x,
                        y: position.y,
                    });
                    tray_ctrl.open(&app_handle, anchor);
                }
                _ => {}
            })
            .build(app)?;

        // Lazily pre-warm the reusable tray popup after startup settles so app launch is never slowed.
        self.schedule_prewarm(app, PREWARM_DELAY);

        Ok(())
    }

    fn schedule_prewarm(&self, app: &AppHandle, delay: Duration) {
        let ctrl = self.clone();
        let app_handle = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(delay).await;
            if ctrl.quitting.load(Ordering::SeqCst) {
                return;
            }
            ctrl.ensure_build_started(&app_handle);
        });
    }

    pub fn notify_playing(&self, app: &AppHandle, playing: bool) {
        if self.last_playing.load(Ordering::Relaxed) == playing {
            return;
        }
        let prev = self.last_playing.swap(playing, Ordering::SeqCst);
        if prev != playing && self.want_open.load(Ordering::SeqCst) {
            let label = self.lock_slot().label.clone();
            if let Some(label) = label {
                if let Some(popup) = app.get_webview_window(&label) {
                    let _ = popup.emit(TRAY_PLAYING_CHANGED_EVENT, playing);
                }
            }
        }
    }

    /// Hides the reusable tray popup (preserving the pre-warmed WebView2) and schedules 5s idle suspend.
    pub fn close(&self, app: &AppHandle) {
        let was_open = self.want_open.swap(false, Ordering::SeqCst);
        let was_shown = self.shown.swap(false, Ordering::SeqCst);
        if !was_open && !was_shown {
            return;
        }
        self.open_seq.fetch_add(1, Ordering::SeqCst);

        let (label, warmed) = {
            let guard = self.lock_slot();
            (guard.label.clone(), guard.warmed)
        };
        if let Some(label) = label {
            if let Some(popup) = app.get_webview_window(&label) {
                let _ = popup.hide();
                let _ = popup.emit(TRAY_HIDE_EVENT, ());
                if warmed {
                    self.mark_tray_inactive(&popup);
                    self.schedule_suspend(app, TRAY_SUSPEND_DELAY);
                }
            }
        }
    }

    pub fn close_window(&self, app: &AppHandle, label: &str) {
        self.hide_if_active(app, label);
    }

    fn hide_if_active(&self, app: &AppHandle, label: &str) {
        let should_hide = {
            let guard = self.lock_slot();
            guard.label.as_deref() == Some(label)
                && (self.want_open.load(Ordering::SeqCst) || self.shown.load(Ordering::SeqCst))
        };
        if should_hide {
            self.close(app);
        }
    }

    /// Permanently destroys the persistent tray popup on app shutdown (0 leaked WebView2 processes).
    pub fn destroy(&self, app: &AppHandle) {
        self.quitting.store(true, Ordering::SeqCst);
        self.open_seq.fetch_add(1, Ordering::SeqCst);
        self.suspend_gen.fetch_add(1, Ordering::SeqCst);
        self.want_open.store(false, Ordering::SeqCst);
        self.shown.store(false, Ordering::SeqCst);
        self.is_suspended.store(false, Ordering::SeqCst);

        let prev = {
            let mut guard = self.lock_slot();
            guard.warmed = false;
            guard.building = false;
            guard.label.take()
        };
        if let Some(label) = prev {
            if let Some(popup) = app.get_webview_window(&label) {
                let _ = popup.destroy();
            }
        }
    }

    fn on_process_failed(&self, app: &AppHandle, label: &str) {
        let should_destroy = {
            let mut guard = self.lock_slot();
            if guard.label.as_deref() == Some(label) {
                guard.label.take();
                guard.warmed = false;
                guard.building = false;
                true
            } else {
                false
            }
        };
        if should_destroy {
            self.suspend_gen.fetch_add(1, Ordering::SeqCst);
            self.want_open.store(false, Ordering::SeqCst);
            self.shown.store(false, Ordering::SeqCst);
            self.is_suspended.store(false, Ordering::SeqCst);
            if let Some(popup) = app.get_webview_window(label) {
                let _ = popup.destroy();
            }
            // Lazily re-warm a clean replacement in the background if not quitting.
            if !self.quitting.load(Ordering::SeqCst) {
                self.schedule_prewarm(app, Duration::from_millis(500));
            }
        }
    }

    /// Opens the persistent tray popup instantaneously when pre-warmed (resuming WebView2, syncing
    /// fresh `localStorage` track + `playing` state via `tray:open` -> `tray:show` in <100 ms),
    /// or builds it off-thread if right-clicked before pre-warm completes.
    fn open(&self, app: &AppHandle, anchor: ScreenAnchor) {
        if self.quitting.load(Ordering::SeqCst) {
            return;
        }
        let seq = self.open_seq.fetch_add(1, Ordering::SeqCst) + 1;
        // Cancel any pending idle suspend immediately.
        self.suspend_gen.fetch_add(1, Ordering::SeqCst);
        *self.lock_anchor() = anchor;
        self.want_open.store(true, Ordering::SeqCst);
        self.shown.store(false, Ordering::SeqCst);

        let (existing_label, warmed, building) = {
            let guard = self.lock_slot();
            (guard.label.clone(), guard.warmed, guard.building)
        };

        if let Some(label) = existing_label {
            if let Some(popup) = app.get_webview_window(&label) {
                if warmed {
                    let playing = self.current_playing();
                    self.resume_and_emit_open(&popup, seq, playing);

                    // Safety retry (in case Resume() needed a brief tick to wake JS) + 80ms fallback reveal.
                    let ctrl = self.clone();
                    let app_clone = app.clone();
                    let label_clone = label;
                    tauri::async_runtime::spawn(async move {
                        tokio::time::sleep(OPEN_RETRY_DELAY).await;
                        if ctrl.open_seq.load(Ordering::SeqCst) != seq
                            || ctrl.shown.load(Ordering::SeqCst)
                            || !ctrl.want_open.load(Ordering::SeqCst)
                        {
                            return;
                        }
                        if let Some(p) = app_clone.get_webview_window(&label_clone) {
                            let _ = p.emit(
                                TRAY_OPEN_EVENT,
                                TrayOpenPayload {
                                    seq,
                                    playing: ctrl.current_playing(),
                                },
                            );
                        }

                        tokio::time::sleep(OPEN_FALLBACK_DELAY.saturating_sub(OPEN_RETRY_DELAY))
                            .await;
                        if ctrl.open_seq.load(Ordering::SeqCst) != seq
                            || ctrl.shown.load(Ordering::SeqCst)
                            || !ctrl.want_open.load(Ordering::SeqCst)
                        {
                            return;
                        }
                        let size = ctrl.lock_slot().last_size;
                        ctrl.reveal_window(&app_clone, &label_clone, size.width, size.height, seq);
                    });
                }
                // If `!warmed`, the window is finishing initial load & will reveal as soon as `tray_show` arrives.
                return;
            }
            // Window vanished unexpectedly — clear slot so we recreate cleanly below.
            let mut guard = self.lock_slot();
            if guard.label.as_deref() == Some(label.as_str()) {
                guard.label = None;
                guard.warmed = false;
            }
        }

        if !building {
            self.ensure_build_started(app);
        }
    }

    fn ensure_build_started(&self, app: &AppHandle) {
        if self.quitting.load(Ordering::SeqCst) {
            return;
        }
        let next_label = {
            let mut guard = self.lock_slot();
            if guard.building {
                return;
            }
            if let Some(ref existing) = guard.label {
                if app.get_webview_window(existing).is_some() {
                    return;
                }
                guard.label = None;
                guard.warmed = false;
            }
            guard.building = true;
            let idx = guard.recreate_counter;
            guard.recreate_counter = guard.recreate_counter.wrapping_add(1);
            if idx == 0 {
                TRAY_MENU_LABEL.to_string()
            } else {
                format!("{TRAY_MENU_LABEL_PREFIX}{idx}")
            }
        };

        let ctrl = self.clone();
        let app_handle = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            ctrl.build_persistent_popup(&app_handle, next_label);
        });
    }

    fn build_persistent_popup(&self, app: &AppHandle, label: String) {
        if self.quitting.load(Ordering::SeqCst) {
            self.lock_slot().building = false;
            return;
        }

        let anchor = *self.lock_anchor();
        let scale = scale_factor_for(app, anchor).unwrap_or(1.0);
        let initial = compute_placement(anchor, DEFAULT_WIDTH, DEFAULT_HEIGHT, scale);

        let mut popup_builder = WebviewWindowBuilder::new(
            app,
            &label,
            WebviewUrl::App("tray.html".into()),
        )
        .title("MeloDesk")
        .position(initial.x, initial.y)
        .inner_size(initial.width, initial.height)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .resizable(false)
        .minimizable(false)
        .maximizable(false)
        .skip_taskbar(true)
        .always_on_top(true)
        .focused(false)
        .visible(false)
        .disable_drag_drop_handler()
        .devtools(cfg!(debug_assertions))
        .on_navigation(|url| crate::is_allowed_app_page_url(url, "/tray.html"));

        #[cfg(windows)]
        let tray_browser_args = crate::shared_webview_browser_args();
        #[cfg(windows)]
        {
            popup_builder = popup_builder.additional_browser_args(&tray_browser_args);
        }

        let popup = match popup_builder.build()
        {
            Ok(w) => w,
            Err(err) => {
                log::warn!("Failed to create persistent tray popup {label}: {err}");
                self.lock_slot().building = false;
                return;
            }
        };

        if self.quitting.load(Ordering::SeqCst) {
            let _ = popup.destroy();
            self.lock_slot().building = false;
            return;
        }

        {
            let mut guard = self.lock_slot();
            guard.label = Some(label.clone());
            guard.building = false;
            guard.warmed = false;
        }

        #[cfg(windows)]
        configure_tray_popup(&popup, self.clone(), app.clone(), label.clone());

        let app_events = app.clone();
        let ctrl_events = self.clone();
        let event_label = label;
        popup.on_window_event(move |event| match event {
            WindowEvent::Focused(false) => {
                if ctrl_events.shown.load(Ordering::SeqCst)
                    && ctrl_events.is_active_window(&event_label)
                {
                    ctrl_events.hide_if_active(&app_events, &event_label);
                }
            }
            WindowEvent::Destroyed => {
                let mut guard = ctrl_events.lock_slot();
                if guard.label.as_deref() == Some(event_label.as_str()) {
                    guard.label.take();
                    guard.warmed = false;
                    guard.building = false;
                    ctrl_events.want_open.store(false, Ordering::SeqCst);
                    ctrl_events.shown.store(false, Ordering::SeqCst);
                    ctrl_events.is_suspended.store(false, Ordering::SeqCst);
                }
            }
            _ => {}
        });
    }

    pub fn show_sized(
        &self,
        app: &AppHandle,
        label: &str,
        width: f64,
        height: f64,
        seq: Option<u64>,
    ) {
        if !self.is_active_window(label) {
            if let Some(stale) = app.get_webview_window(label) {
                let _ = stale.destroy();
            }
            return;
        }
        if !width.is_finite()
            || !height.is_finite()
            || !(1.0..=MAX_SIZE).contains(&width)
            || !(1.0..=MAX_SIZE).contains(&height)
        {
            self.hide_if_active(app, label);
            return;
        }

        let w = width.ceil();
        let h = height.ceil();
        let first_warm = {
            let mut guard = self.lock_slot();
            guard.last_size = PopupSize {
                width: w,
                height: h,
            };
            let was_warmed = guard.warmed;
            guard.warmed = true;
            !was_warmed
        };

        let cur_seq = self.open_seq.load(Ordering::SeqCst);
        if let Some(req_seq) = seq {
            if req_seq != cur_seq {
                // Stale handshake from an earlier rapid click or closed popup.
                return;
            }
        }

        if !self.want_open.load(Ordering::SeqCst) || self.quitting.load(Ordering::SeqCst) {
            // Silent pre-warm completed (or closed before response arrived): stay hidden in low-memory mode!
            if let Some(popup) = app.get_webview_window(label) {
                let _ = popup.hide();
                let _ = popup.emit(TRAY_HIDE_EVENT, ());
                self.mark_tray_inactive(&popup);
                if first_warm || !self.is_suspended.load(Ordering::SeqCst) {
                    self.schedule_suspend(app, TRAY_SUSPEND_DELAY);
                }
            }
            return;
        }

        self.reveal_window(app, label, w, h, cur_seq);
    }

    fn reveal_window(&self, app: &AppHandle, label: &str, width: f64, height: f64, seq: u64) {
        if !self.is_active_window(label)
            || !self.want_open.load(Ordering::SeqCst)
            || self.open_seq.load(Ordering::SeqCst) != seq
        {
            return;
        }
        let Some(popup) = app.get_webview_window(label) else {
            return;
        };

        let anchor = *self.lock_anchor();
        let scale = scale_factor_for(app, anchor)
            .or_else(|| popup.scale_factor().ok().map(crate::suspend::sanitize_scale))
            .unwrap_or(1.0);
        let bounds = compute_placement(anchor, width, height, scale);

        let _ = popup.set_size(Size::Logical(LogicalSize::new(bounds.width, bounds.height)));
        let _ = popup.set_position(Position::Logical(LogicalPosition::new(bounds.x, bounds.y)));

        let already_shown = self.shown.load(Ordering::SeqCst);
        if !already_shown {
            let _ = popup.show();
            crate::suspend::raise_window_topmost(&popup, true);
            let _ = popup.set_focus();
            // Arm blur-to-close only after show/topmost/foreground/focus complete so Windows 11
            // tray overflow activation cannot immediately dismiss the popup before reveal.
            if self.is_active_window(label)
                && self.want_open.load(Ordering::SeqCst)
                && self.open_seq.load(Ordering::SeqCst) == seq
            {
                self.shown.store(true, Ordering::SeqCst);
            }
        }
    }

    fn schedule_suspend(&self, app: &AppHandle, delay: Duration) {
        let gen = self.suspend_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let ctrl = self.clone();
        let app_handle = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(delay).await;
            if ctrl.suspend_gen.load(Ordering::SeqCst) != gen
                || ctrl.want_open.load(Ordering::SeqCst)
                || ctrl.quitting.load(Ordering::SeqCst)
            {
                return;
            }
            let label = {
                let guard = ctrl.lock_slot();
                if !guard.warmed {
                    return;
                }
                guard.label.clone()
            };
            if let Some(label) = label {
                if let Some(popup) = app_handle.get_webview_window(&label) {
                    ctrl.try_suspend_tray_webview(&app_handle, &popup, label, gen);
                }
            }
        });
    }

    fn mark_tray_inactive(&self, win: &WebviewWindow) {
        let ctrl = self.clone();
        crate::suspend::mark_webview_inactive_if(win, move || {
            !ctrl.want_open.load(Ordering::SeqCst) && !ctrl.quitting.load(Ordering::SeqCst)
        });
    }

    fn try_suspend_tray_webview(
        &self,
        app: &AppHandle,
        win: &WebviewWindow,
        label: String,
        gen: u64,
    ) {
        let ctrl_can = self.clone();
        let ctrl_resume = self.clone();
        let ctrl_stale = self.clone();
        let app_cb = app.clone();
        crate::suspend::try_suspend_webview_guarded(
            win,
            Arc::clone(&self.is_suspended),
            move || {
                ctrl_can.suspend_gen.load(Ordering::SeqCst) == gen
                    && !ctrl_can.want_open.load(Ordering::SeqCst)
                    && !ctrl_can.quitting.load(Ordering::SeqCst)
            },
            move || !ctrl_resume.quitting.load(Ordering::SeqCst),
            || log::debug!("Tray popup WebView2 suspended for low idle RAM/CPU"),
            move || {
                if ctrl_stale.want_open.load(Ordering::SeqCst)
                    && !ctrl_stale.shown.load(Ordering::SeqCst)
                {
                    let seq = ctrl_stale.open_seq.load(Ordering::SeqCst);
                    let playing = ctrl_stale.current_playing();
                    if let Some(p) = app_cb.get_webview_window(&label) {
                        let _ = p.emit(TRAY_OPEN_EVENT, TrayOpenPayload { seq, playing });
                    }
                }
            },
        );
    }

    fn resume_and_emit_open(&self, win: &WebviewWindow, seq: u64, playing: bool) {
        let open_seq_ref = Arc::clone(&self.open_seq);
        let win_for_emit = win.clone();
        let _ = crate::suspend::resume_webview_with(
            win,
            Arc::clone(&self.is_suspended),
            true,
            false,
            move || {
                if open_seq_ref.load(Ordering::SeqCst) == seq {
                    let _ = win_for_emit.emit(TRAY_OPEN_EVENT, TrayOpenPayload { seq, playing });
                }
            },
        );
    }

    pub fn run_action(
        &self,
        app: &AppHandle,
        label: &str,
        action: &str,
        player: &NativeAudioEngine,
        suspend: &SuspendController,
    ) {
        if !self.is_active_window(label) {
            return;
        }
        match action {
            "open" => {
                self.hide_if_active(app, label);
                let latest = Some(player.state());
                let exited_mini = app.try_state::<crate::ipc::AppState>().is_some_and(|s| {
                    s.window_mode
                        .exit_mini_if_active(app, suspend, latest.clone())
                });
                if !exited_mini {
                    suspend.show_and_resume(app, latest);
                }
            }
            "toggle" => {
                if player.state().status.is_playing() {
                    player.pause();
                } else {
                    player.play();
                }
            }
            "next" => {
                suspend.deliver_to_main(app, |h| {
                    let _ = h.emit_to("main", "player:key", PlayerKey::Next);
                });
            }
            "previous" => {
                suspend.deliver_to_main(app, |h| {
                    let _ = h.emit_to("main", "player:key", PlayerKey::Previous);
                });
            }
            "quit" => {
                if let Some(state) = app.try_state::<crate::ipc::AppState>() {
                    state.window_mode.destroy_mini_only(app);
                }
                self.destroy(app);
                suspend.mark_quitting();
                player.shutdown_airplay();
                player.dispose();
                if let Some(login) = app.get_webview_window("google-login") {
                    let _ = login.destroy();
                }
                app.exit(0);
            }
            _ => {}
        }
    }
}

fn load_tray_icon(app: &AppHandle) -> tauri::Result<tauri::image::Image<'static>> {
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSMICON};
        let size = match unsafe { GetSystemMetrics(SM_CXSMICON) } {
            n if n > 0 => n as u32,
            _ => 32,
        };
        if let Ok(icon) = tauri::image::Image::from_app_icon_resource(size) {
            return Ok(icon);
        }
    }
    app.default_window_icon()
        .cloned()
        .map(tauri::image::Image::to_owned)
        .ok_or_else(|| tauri::Error::AssetNotFound("default window icon".into()))
}

fn scale_factor_for(app: &AppHandle, anchor: ScreenAnchor) -> Option<f64> {
    if anchor.x.is_finite() && anchor.y.is_finite() {
        if let Ok(monitors) = app.available_monitors() {
            let x = anchor.x.round() as i64;
            let y = anchor.y.round() as i64;
            for m in monitors {
                let pos = m.position();
                let size = m.size();
                let left = i64::from(pos.x);
                let top = i64::from(pos.y);
                let right = left + i64::from(size.width);
                let bottom = top + i64::from(size.height);
                if x >= left && x < right && y >= top && y < bottom {
                    let sf = m.scale_factor();
                    if sf.is_finite() && (0.25..=16.0).contains(&sf) {
                        return Some(sf);
                    }
                }
            }
        }
    }
    app.get_webview_window("main")
        .and_then(|w| w.scale_factor().ok())
        .map(crate::suspend::sanitize_scale)
}

#[cfg(windows)]
fn current_cursor_pos() -> Option<ScreenAnchor> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

    unsafe {
        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            Some(ScreenAnchor {
                x: pt.x as f64,
                y: pt.y as f64,
            })
        } else {
            None
        }
    }
}

#[cfg(not(windows))]
fn current_cursor_pos() -> Option<ScreenAnchor> {
    None
}

fn work_area_logical(anchor: ScreenAnchor, scale: f64) -> (f64, f64, f64, f64) {
    #[cfg(windows)]
    if anchor.x.is_finite() && anchor.y.is_finite() {
        if let Some((left, top, right, bottom)) = crate::suspend::monitor_work_area_for_point(
            anchor.x.round() as i32,
            anchor.y.round() as i32,
        ) {
            return (
                (left as f64) / scale,
                (top as f64) / scale,
                ((i64::from(right) - i64::from(left)) as f64) / scale,
                ((i64::from(bottom) - i64::from(top)) as f64) / scale,
            );
        }
    }
    let _ = (anchor, scale);
    (0.0, 0.0, 1920.0, 1040.0)
}

/// Computes logical window bounds placing the inner menu's bottom-right corner at the cursor,
/// clamped inside the monitor work area (above the Windows taskbar).
fn compute_placement(anchor_phys: ScreenAnchor, width: f64, height: f64, scale: f64) -> Placement {
    let scale = crate::suspend::sanitize_scale(scale);
    let ax = if anchor_phys.x.is_finite() {
        anchor_phys.x
    } else {
        0.0
    };
    let ay = if anchor_phys.y.is_finite() {
        anchor_phys.y
    } else {
        0.0
    };
    let at_x = ax / scale;
    let at_y = ay / scale;
    let (area_x, area_y, area_w, area_h) = work_area_logical(ScreenAnchor { x: ax, y: ay }, scale);

    let inner_w = width - 2.0 * TRAY_MENU_MARGIN;
    let inner_h = height - 2.0 * TRAY_MENU_MARGIN;
    let within = |corner: f64, start: f64, length: f64, size: f64| -> f64 {
        (start + EDGE_GAP).max((corner - size).min(start + length - EDGE_GAP - size))
    };
    Placement {
        x: (within(at_x, area_x, area_w, inner_w) - TRAY_MENU_MARGIN).round(),
        y: (within(at_y, area_y, area_h, inner_h) - TRAY_MENU_MARGIN).round(),
        width,
        height,
    }
}

#[cfg(windows)]
fn configure_tray_popup(
    win: &WebviewWindow,
    ctrl: TrayController,
    app: AppHandle,
    label: String,
) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongW, SetWindowLongW, GWL_EXSTYLE, WS_EX_TOOLWINDOW,
    };

    if let Ok(hwnd) = win.hwnd() {
        unsafe {
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE);
            SetWindowLongW(hwnd, GWL_EXSTYLE, ex | (WS_EX_TOOLWINDOW.0 as i32));
        }
    }

    crate::suspend::configure_transparent_app_webview(win, "/tray.html", move || {
        ctrl.on_process_failed(&app, &label);
    });
}

#[cfg(test)]
pub(crate) mod prop_bridge {
    use super::*;

    pub(crate) fn compute_tray_placement(
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        scale: f64,
    ) -> (f64, f64, f64, f64) {
        let p = super::compute_placement(ScreenAnchor { x, y }, width, height, scale);
        (p.x, p.y, p.width, p.height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_window_label_matcher_accepts_legacy_and_monotonic_labels() {
        assert!(is_tray_window_label("tray-menu"));
        assert!(is_tray_window_label("tray-menu-1"));
        assert!(is_tray_window_label("tray-menu-42"));
        assert!(!is_tray_window_label("main"));
        assert!(!is_tray_window_label("google-login"));
        assert!(!is_tray_window_label("tray-menu_other"));
    }
}
