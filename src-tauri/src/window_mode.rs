use crate::audio::{lock_unpoison, NativeAudioEngine};
use crate::suspend::SuspendController;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{
    AppHandle, Emitter, Manager, Monitor, PhysicalPosition, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder, WindowEvent,
};

pub const MIN_WINDOW_WIDTH: u32 = 480;
pub const MIN_WINDOW_HEIGHT: u32 = 600;
const MAX_WINDOW_WIDTH: u32 = 7680;
const MAX_WINDOW_HEIGHT: u32 = 4320;
const MAX_ABS_WINDOW_COORD: i32 = 1_000_000;

pub const MINI_WINDOW_LABEL: &str = "mini-player";
pub const MINI_QUEUE_WINDOW_LABEL: &str = "mini-queue";
pub const MINI_QUEUE_STATE_EVENT: &str = "mini:queueState";

pub const MINI_PILL_WIDTH_MIN: f64 = 360.0;
pub const MINI_PILL_WIDTH_DEFAULT: f64 = 520.0;
pub const MINI_PILL_WIDTH_MAX: f64 = 720.0;
pub const MINI_PILL_HEIGHT: f64 = 64.0;
pub const MINI_PAD_X: f64 = 24.0;
pub const MINI_PAD_TOP: f64 = 64.0;
pub const MINI_PAD_BOTTOM: f64 = 28.0;
pub const MINI_WINDOW_HEIGHT: f64 = MINI_PILL_HEIGHT + MINI_PAD_TOP + MINI_PAD_BOTTOM;

pub const MINI_QUEUE_PAD_X: f64 = 24.0;
pub const MINI_QUEUE_PAD_TOP: f64 = 24.0;
pub const MINI_QUEUE_PAD_BOTTOM: f64 = 24.0;
pub const MINI_QUEUE_PANEL_HEIGHT: f64 = 304.0;
pub const MINI_QUEUE_WINDOW_HEIGHT: f64 =
    MINI_QUEUE_PAD_TOP + MINI_QUEUE_PANEL_HEIGHT + MINI_QUEUE_PAD_BOTTOM;
pub const MINI_QUEUE_GAP: f64 = 8.0;
pub const MINI_QUEUE_CORNER_RADIUS: f64 = 28.0;

const MINI_DEFAULT_MARGIN: f64 = 24.0;
const MINI_SEEK_CORRIDOR_TOP: f64 = 40.0;
const MINI_EDGE_HANDLE_PAD: f64 = 6.0;
const MAIN_FADE_OUT_MS: u64 = 190;
const MAIN_FADE_IN_MS: u64 = 200;
const MINI_FADE_OUT_MS: u64 = 190;
const MINI_PREPARE_FALLBACK: Duration = Duration::from_millis(1500);
const MINI_PARK_SUSPEND_DELAY: Duration = Duration::from_secs(15);
#[cfg(windows)]
const MINI_POST_RESUME_SETTLE: Duration = Duration::from_millis(20);
#[cfg(windows)]
const MINI_POST_RESUME_RETRY: Duration = Duration::from_millis(80);
const QUEUE_PREWARM_DELAY: Duration = Duration::from_millis(250);
const QUEUE_READY_TIMEOUT: Duration = Duration::from_millis(600);
const QUEUE_PREWARM_SUSPEND_DELAY: Duration = Duration::from_secs(3);
const QUEUE_CLOSE_SUSPEND_DELAY: Duration = Duration::from_secs(15);
const QUEUE_CLOSE_FINALIZE_FALLBACK: Duration = Duration::from_millis(350);
#[cfg(windows)]
const QUEUE_POST_RESUME_SETTLE: Duration = Duration::from_millis(20);
#[cfg(windows)]
const QUEUE_POST_RESUME_RETRY: Duration = Duration::from_millis(80);
#[cfg(any(windows, test))]
const MINI_NEAR_HALO_PX: f64 = 64.0;
#[cfg(any(windows, test))]
const MINI_MID_HALO_PX: f64 = 240.0;
#[cfg(any(windows, test))]
const MINI_STILL_BACKOFF_TICKS: u8 = 4;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum QueueSide {
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MiniQueueState {
    pub open: bool,
    pub side: QueueSide,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MiniQueueEvent {
    pub open: bool,
    pub side: QueueSide,
    pub reduced_motion: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MiniReadyStatus {
    pub native_blur: bool,
    pub reduced_motion: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MiniRevealEvent {
    pub reduced_motion: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MiniPrepareEvent {
    pub reduced_motion: bool,
    pub seq: u64,
}

/// Smooth C1 cosine ease-in-out progress in `[0.0, 1.0]` for window opacity fades.
/// Zero derivative at both endpoints prevents any abrupt frame-1 pop or hard cutoff.
pub(crate) fn smooth_fade_progress(t: f64) -> f64 {
    if !t.is_finite() || t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    0.5 * (1.0 - (std::f64::consts::PI * t).cos())
}

/// Interpolates layered window alpha (`0..=255`) using `smooth_fade_progress`.
pub(crate) fn interpolate_fade_alpha(from: u8, to: u8, t: f64) -> u8 {
    if !t.is_finite() || t <= 0.0 {
        return from;
    }
    if t >= 1.0 {
        return to;
    }
    let eased = smooth_fade_progress(t);
    let val = f64::from(from) + (f64::from(to) - f64::from(from)) * eased;
    val.round().clamp(0.0, 255.0) as u8
}

/// Computes proportional fade duration when reversing mid-fade from an intermediate alpha.
pub(crate) fn proportional_fade_duration_ms(from: u8, to: u8, full_ms: u64) -> u64 {
    let delta = u64::from(from.abs_diff(to));
    if delta == 0 || full_ms == 0 {
        return 0;
    }
    ((full_ms.saturating_mul(delta) + 127) / 255).max(16)
}

/// Adaptive poll cadence for the unified dual-HWND click-through cursor tracker:
/// - 16ms (~60Hz) when engaged, draining pill leave grace ticks, or inside the ±64px approach halo
/// - 50ms (20Hz) while moving or within the ±240px mid-range halo
/// - 100ms (10Hz) when stationary far away from both windows and already click-through
#[cfg(any(windows, test))]
pub(crate) fn click_through_poll_interval_ms(
    engaged: bool,
    leave_ticks: u8,
    near_window: bool,
    mid_window: bool,
    still_ticks: u8,
    ignoring: bool,
) -> u64 {
    if engaged || leave_ticks > 0 || near_window {
        16
    } else if mid_window || !ignoring || still_ticks < MINI_STILL_BACKOFF_TICKS {
        50
    } else {
        100
    }
}

#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BackdropDims {
    pill_width_bits: u32,
    scale_bits: u32,
}

#[cfg(any(windows, test))]
impl BackdropDims {
    fn new(pill_width: f64, scale: f64) -> Self {
        let s = crate::suspend::sanitize_scale(scale) as f32;
        let w = clamp_mini_pill_width(pill_width) as f32;
        Self {
            pill_width_bits: w.to_bits(),
            scale_bits: s.to_bits(),
        }
    }

    #[cfg(windows)]
    fn pill_width(self) -> f64 {
        f64::from(f32::from_bits(self.pill_width_bits))
    }

    #[cfg(windows)]
    fn scale(self) -> f64 {
        f64::from(f32::from_bits(self.scale_bits))
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SavedWindowState {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mini_x: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mini_y: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mini_width: Option<u32>,
}

pub fn clamp_mini_pill_width(width: f64) -> f64 {
    if !width.is_finite() {
        return MINI_PILL_WIDTH_DEFAULT;
    }
    width.clamp(MINI_PILL_WIDTH_MIN, MINI_PILL_WIDTH_MAX).round()
}

pub fn is_valid_window_bounds(width: u32, height: u32) -> bool {
    (MIN_WINDOW_WIDTH..=MAX_WINDOW_WIDTH).contains(&width)
        && (MIN_WINDOW_HEIGHT..=MAX_WINDOW_HEIGHT).contains(&height)
}

fn is_valid_window_coord(coord: i32) -> bool {
    (-MAX_ABS_WINDOW_COORD..=MAX_ABS_WINDOW_COORD).contains(&coord)
}

pub fn load_window_state(path: &Path) -> Option<SavedWindowState> {
    let raw = std::fs::read_to_string(path).ok()?;
    let mut parsed: SavedWindowState = serde_json::from_str(&raw).ok()?;
    if !is_valid_window_bounds(parsed.width, parsed.height)
        || !is_valid_window_coord(parsed.x)
        || !is_valid_window_coord(parsed.y)
    {
        return None;
    }
    if parsed
        .mini_x
        .is_some_and(|x| !is_valid_window_coord(x))
        || parsed
            .mini_y
            .is_some_and(|y| !is_valid_window_coord(y))
    {
        parsed.mini_x = None;
        parsed.mini_y = None;
    }
    Some(parsed)
}

pub fn save_window_state(path: &Path, state: SavedWindowState) {
    if !is_valid_window_bounds(state.width, state.height) {
        return;
    }
    let Ok(json) = serde_json::to_string(&state) else {
        return;
    };
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, json.as_bytes()).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

pub fn is_window_visible_on_monitors(state: SavedWindowState, monitors: &[Monitor]) -> bool {
    if !is_valid_window_bounds(state.width, state.height) {
        return false;
    }
    let x = i64::from(state.x);
    let y = i64::from(state.y);
    let w = i64::from(state.width);
    monitors.iter().any(|m| {
        let pos = m.position();
        let size = m.size();
        let mx = i64::from(pos.x);
        let my = i64::from(pos.y);
        let mw = i64::from(size.width);
        let mh = i64::from(size.height);
        x + w > mx + 120 && x < mx + mw - 120 && y >= my - 24 && y < my + mh - 80
    })
}

fn is_mini_pill_visible_on_monitors(
    win_x: i32,
    win_y: i32,
    pill_width: f64,
    scale: f64,
    monitors: &[Monitor],
) -> bool {
    let scale = crate::suspend::sanitize_scale(scale);
    let pill_width = clamp_mini_pill_width(pill_width);
    let pill_x = i64::from(win_x) + (MINI_PAD_X * scale).round() as i64;
    let pill_y = i64::from(win_y) + (MINI_PAD_TOP * scale).round() as i64;
    let pill_w = (pill_width * scale).round() as i64;
    let pill_h = (MINI_PILL_HEIGHT * scale).round() as i64;
    let min_x_vis = (pill_w / 3).clamp(64, 140);
    let min_y_vis = (pill_h / 2).clamp(24, 48);
    monitors.iter().any(|m| {
        let wa = m.work_area();
        let mx = i64::from(wa.position.x);
        let my = i64::from(wa.position.y);
        let mw = i64::from(wa.size.width);
        let mh = i64::from(wa.size.height);
        pill_x + pill_w >= mx + min_x_vis
            && pill_x <= mx + mw - min_x_vis
            && pill_y >= my - 12
            && pill_y <= my + mh - min_y_vis
    })
}

#[inline]
fn clamp_i64_to_i32(v: i64) -> i32 {
    v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// Anchors the visible floating pill near the top-right corner of the monitor's work area:
/// `win_y = work_y` places `pill_top` at `work_y + MINI_PAD_TOP` (64px at 1x) so the rising
/// hover seek bar & time badge keep full headroom inside the monitor while leaving ample room
/// below for downward queue placement.
pub(crate) fn compute_default_mini_position(
    work_x: i32,
    work_y: i32,
    work_w: i32,
    pill_width: f64,
    scale: f64,
) -> (i32, i32) {
    let scale = crate::suspend::sanitize_scale(scale);
    let pill_width = clamp_mini_pill_width(pill_width);
    let pad_x = (MINI_PAD_X * scale).round() as i64;
    let pill_w = (pill_width * scale).round() as i64;
    let margin = (MINI_DEFAULT_MARGIN * scale).round() as i64;

    let wx = i64::from(work_x);
    let min_win_x = wx - pad_x;
    let x = (wx + i64::from(work_w) - margin - pad_x - pill_w).max(min_win_x);
    (clamp_i64_to_i32(x), work_y)
}

/// Computes adaptive Up/Down placement and physical `queue_win_y` for the separate owned
/// `mini-queue` window while keeping `mini-player` 100% stationary!
///
/// - `preferred_side == None` (fresh open): opens `Down` when `wa_bottom - pill_bottom >= needed`,
///   else `Up` when `pill_top - wa_top >= needed`, else picks the side with more space and clamps
///   `card_top` cleanly within `[wa_top, (wa_bottom - card_h).max(wa_top)]`.
/// - `preferred_side == Some(cur)` (during live drag while open): keeps `cur` as long as the card
///   fits within `[wa_top, wa_bottom]` (zero jitter!), otherwise flips to the opposite side if it
///   fits, else clamps cleanly.
pub(crate) fn compute_queue_placement(
    mini_y: i32,
    scale: f64,
    wa_top: i32,
    wa_bottom: i32,
    preferred_side: Option<QueueSide>,
) -> (QueueSide, i32) {
    let scale = crate::suspend::sanitize_scale(scale);
    let wa_top = i64::from(wa_top);
    let wa_bottom = i64::from(wa_bottom);
    let pill_top = i64::from(mini_y) + (MINI_PAD_TOP * scale).round() as i64;
    let pill_bottom = pill_top + (MINI_PILL_HEIGHT * scale).round() as i64;
    let card_h = (MINI_QUEUE_PANEL_HEIGHT * scale).round() as i64;
    let gap = (MINI_QUEUE_GAP * scale).round() as i64;
    let q_pad_top = (MINI_QUEUE_PAD_TOP * scale).round() as i64;

    let down_card_top = pill_bottom + gap;
    let up_card_top = pill_top - gap - card_h;
    let space_below = wa_bottom - pill_bottom;
    let space_above = pill_top - wa_top;

    let fits_down = down_card_top >= wa_top && down_card_top + card_h <= wa_bottom;
    let fits_up = up_card_top >= wa_top && up_card_top + card_h <= wa_bottom;

    let max_card_top = (wa_bottom - card_h).max(wa_top);
    let clamp_card_top = |raw: i64| raw.clamp(wa_top, max_card_top);

    let (side, card_top) = match preferred_side {
        None | Some(QueueSide::Down) => {
            if fits_down {
                (QueueSide::Down, down_card_top)
            } else if fits_up {
                (QueueSide::Up, up_card_top)
            } else if space_below >= space_above {
                (QueueSide::Down, clamp_card_top(down_card_top))
            } else {
                (QueueSide::Up, clamp_card_top(up_card_top))
            }
        }
        Some(QueueSide::Up) => {
            if fits_up {
                (QueueSide::Up, up_card_top)
            } else if fits_down {
                (QueueSide::Down, down_card_top)
            } else if space_above >= space_below {
                (QueueSide::Up, clamp_card_top(up_card_top))
            } else {
                (QueueSide::Down, clamp_card_top(down_card_top))
            }
        }
    };

    (side, clamp_i64_to_i32(card_top - q_pad_top))
}

/// Exact rounded-rectangle hit-test used for both the 32px-radius pill and 28px-radius queue card.
fn point_in_rounded_rect(
    x: f64,
    y: f64,
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
    radius: f64,
) -> bool {
    if !x.is_finite()
        || !y.is_finite()
        || !left.is_finite()
        || !top.is_finite()
        || !right.is_finite()
        || !bottom.is_finite()
        || right < left
        || bottom < top
        || x < left
        || x > right
        || y < top
        || y > bottom
    {
        return false;
    }
    let r = if radius.is_finite() && radius > 0.0 {
        radius.min((right - left) * 0.5).min((bottom - top) * 0.5)
    } else {
        0.0
    };
    let inner_left = left + r;
    let inner_right = (right - r).max(inner_left);
    let inner_top = top + r;
    let inner_bottom = (bottom - r).max(inner_top);
    let cx = x.clamp(inner_left, inner_right);
    let cy = y.clamp(inner_top, inner_bottom);
    let dx = x - cx;
    let dy = y - cy;
    dx * dx + dy * dy <= r * r
}

/// Exact capsule/stadium hit-test in logical coordinates local to `mini-player`,
/// including a subtle horizontal grip tolerance so left/right resize handles catch cleanly.
pub(crate) fn point_in_pill_stadium(local_x: f64, local_y: f64, pill_width: f64) -> bool {
    let left = MINI_PAD_X - MINI_EDGE_HANDLE_PAD;
    let right = MINI_PAD_X + pill_width + MINI_EDGE_HANDLE_PAD;
    let top = MINI_PAD_TOP - 2.0;
    let bottom = MINI_PAD_TOP + MINI_PILL_HEIGHT + 2.0;
    point_in_rounded_rect(
        local_x,
        local_y,
        left,
        top,
        right,
        bottom,
        MINI_PILL_HEIGHT * 0.5 + 2.0,
    )
}

fn point_in_seek_corridor(local_x: f64, local_y: f64, pill_w: f64) -> bool {
    let side = MINI_PILL_HEIGHT * 0.5;
    let left = MINI_PAD_X + side - 12.0;
    let right = MINI_PAD_X + pill_w - side + 12.0;
    let top = MINI_PAD_TOP - MINI_SEEK_CORRIDOR_TOP;
    let bottom = MINI_PAD_TOP + 6.0;
    (left..=right).contains(&local_x) && (top..=bottom).contains(&local_y)
}

/// Interactive hit-test region for `mini-player` (fixed 156px height, NEVER includes a queue zone):
/// - Always covers the 64px pill capsule + left/right resize handles.
/// - When `engaged && !queue_above`: also covers the top pop-up seek/volume corridor.
/// - When `queue_above` (`queue_open && queue_side == Up`): seek corridor is DISABLED so the top
///   64px transparent headroom stays click-through and unobstructed while traveling to `mini-queue`.
pub(crate) fn point_in_pill_interactive_zone(
    local_x: f64,
    local_y: f64,
    win_width: f64,
    engaged: bool,
    queue_above: bool,
) -> bool {
    let pill_w = (win_width - MINI_PAD_X * 2.0).max(MINI_PILL_WIDTH_MIN);
    if point_in_pill_stadium(local_x, local_y, pill_w) {
        return true;
    }
    engaged && !queue_above && point_in_seek_corridor(local_x, local_y, pill_w)
}

/// Exact 28px-radius rounded-rectangle hit-test in logical coordinates local to `mini-queue`:
/// covers ONLY `[24 - 6, 24 + pill_w + 6]` × `[24 - 2, 24 + 304 + 2]`, keeping all 24px shadow
/// margins (especially the bottom 24px margin overlapping `mini-player` when `side == Up`) click-through!
pub(crate) fn point_in_queue_card(local_x: f64, local_y: f64, win_width: f64) -> bool {
    let pill_w = (win_width - MINI_QUEUE_PAD_X * 2.0).max(MINI_PILL_WIDTH_MIN);
    let left = MINI_QUEUE_PAD_X - MINI_EDGE_HANDLE_PAD;
    let right = MINI_QUEUE_PAD_X + pill_w + MINI_EDGE_HANDLE_PAD;
    let top = MINI_QUEUE_PAD_TOP - 2.0;
    let bottom = MINI_QUEUE_PAD_TOP + MINI_QUEUE_PANEL_HEIGHT + 2.0;
    point_in_rounded_rect(
        local_x,
        local_y,
        left,
        top,
        right,
        bottom,
        MINI_QUEUE_CORNER_RADIUS + 2.0,
    )
}

struct AtomicFlagGuard(Arc<AtomicBool>);

impl Drop for AtomicFlagGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

struct WindowModeInner {
    mini: AtomicBool,
    mini_prepared: AtomicBool,
    mini_main_fade_done: AtomicBool,
    mini_uncloaked: AtomicBool,
    mini_commit_acked: AtomicBool,
    mini_reduced_motion: AtomicBool,
    mini_hwnd: AtomicIsize,
    mini_suspended: Arc<AtomicBool>,
    mini_suspend_gen: AtomicU64,
    building: Arc<AtomicBool>,
    resizing: Arc<AtomicBool>,
    queue_open: AtomicBool,
    queue_closing: AtomicBool,
    queue_side_up: AtomicBool,
    queue_ready: AtomicBool,
    queue_suspended: Arc<AtomicBool>,
    queue_animate_acked: AtomicBool,
    queue_hwnd: AtomicIsize,
    queue_op_gen: AtomicU64,
    queue_suspend_gen: AtomicU64,
    queue_build_lock: tokio::sync::Mutex<()>,
    queue_ready_notify: tokio::sync::Notify,
    native_blur: AtomicBool,
    mini_gen: AtomicU64,
    mini_scale_bits: AtomicU64,
    #[cfg(any(windows, test))]
    pill_backdrop_target: Mutex<Option<BackdropDims>>,
    #[cfg(any(windows, test))]
    queue_backdrop_target: Mutex<Option<BackdropDims>>,
    #[cfg(windows)]
    backdrop_pending: AtomicBool,
    save_seq: AtomicU64,
    save_running: AtomicBool,
    state: Mutex<Option<SavedWindowState>>,
    state_path: Option<PathBuf>,
}

/// Manages normal `main` window bounds, the stationary floating pill mini-player (`mini-player`),
/// and its separate owned detached queue window (`mini-queue`) with adaptive Up/Down placement.
#[derive(Clone)]
pub struct WindowModeController {
    inner: Arc<WindowModeInner>,
}

impl WindowModeController {
    pub fn new(initial: Option<SavedWindowState>, state_path: Option<PathBuf>) -> Self {
        Self {
            inner: Arc::new(WindowModeInner {
                mini: AtomicBool::new(false),
                mini_prepared: AtomicBool::new(false),
                mini_main_fade_done: AtomicBool::new(false),
                mini_uncloaked: AtomicBool::new(false),
                mini_commit_acked: AtomicBool::new(false),
                mini_reduced_motion: AtomicBool::new(false),
                mini_hwnd: AtomicIsize::new(0),
                mini_suspended: Arc::new(AtomicBool::new(false)),
                mini_suspend_gen: AtomicU64::new(0),
                building: Arc::new(AtomicBool::new(false)),
                resizing: Arc::new(AtomicBool::new(false)),
                queue_open: AtomicBool::new(false),
                queue_closing: AtomicBool::new(false),
                queue_side_up: AtomicBool::new(false),
                queue_ready: AtomicBool::new(false),
                queue_suspended: Arc::new(AtomicBool::new(false)),
                queue_animate_acked: AtomicBool::new(false),
                queue_hwnd: AtomicIsize::new(0),
                queue_op_gen: AtomicU64::new(0),
                queue_suspend_gen: AtomicU64::new(0),
                queue_build_lock: tokio::sync::Mutex::new(()),
                queue_ready_notify: tokio::sync::Notify::new(),
                native_blur: AtomicBool::new(false),
                mini_gen: AtomicU64::new(0),
                mini_scale_bits: AtomicU64::new(1.0_f64.to_bits()),
                #[cfg(any(windows, test))]
                pill_backdrop_target: Mutex::new(None),
                #[cfg(any(windows, test))]
                queue_backdrop_target: Mutex::new(None),
                #[cfg(windows)]
                backdrop_pending: AtomicBool::new(false),
                save_seq: AtomicU64::new(0),
                save_running: AtomicBool::new(false),
                state: Mutex::new(initial),
                state_path,
            }),
        }
    }

    pub fn is_mini(&self) -> bool {
        self.inner.mini.load(Ordering::SeqCst)
    }

    pub fn is_native_blur_active(&self) -> bool {
        self.inner.native_blur.load(Ordering::SeqCst)
    }

    pub fn mini_ready_status(&self) -> MiniReadyStatus {
        MiniReadyStatus {
            native_blur: self.is_native_blur_active(),
            reduced_motion: self.inner.mini_reduced_motion.load(Ordering::SeqCst)
                || crate::suspend::os_prefers_reduced_motion(),
        }
    }

    fn reset_mini_transition_flags(&self) {
        self.inner.mini_prepared.store(false, Ordering::SeqCst);
        self.inner.mini_main_fade_done.store(false, Ordering::SeqCst);
        self.inner.mini_uncloaked.store(false, Ordering::SeqCst);
        self.inner.mini_commit_acked.store(false, Ordering::SeqCst);
        self.inner.mini_reduced_motion.store(false, Ordering::SeqCst);
    }

    fn should_begin_mini_reveal(&self, gen: u64) -> bool {
        self.inner.mini_gen.load(Ordering::SeqCst) == gen
            && self.is_mini()
            && self.inner.mini_prepared.load(Ordering::SeqCst)
            && self.inner.mini_main_fade_done.load(Ordering::SeqCst)
    }

    pub fn is_queue_open(&self) -> bool {
        self.inner.queue_open.load(Ordering::SeqCst)
    }

    pub fn queue_side(&self) -> QueueSide {
        if self.inner.queue_side_up.load(Ordering::SeqCst) {
            QueueSide::Up
        } else {
            QueueSide::Down
        }
    }

    fn set_queue_side(&self, side: QueueSide) {
        self.inner
            .queue_side_up
            .store(side == QueueSide::Up, Ordering::SeqCst);
    }

    pub fn queue_state(&self) -> MiniQueueState {
        MiniQueueState {
            open: self.is_queue_open(),
            side: self.queue_side(),
        }
    }

    fn mini_scale(&self) -> f64 {
        crate::suspend::sanitize_scale(f64::from_bits(
            self.inner.mini_scale_bits.load(Ordering::Relaxed),
        ))
    }

    fn set_mini_scale(&self, scale: f64) -> f64 {
        let s = crate::suspend::sanitize_scale(scale);
        self.inner
            .mini_scale_bits
            .store(s.to_bits(), Ordering::Relaxed);
        s
    }

    pub fn snapshot(&self) -> Option<SavedWindowState> {
        *lock_unpoison(&self.inner.state)
    }

    fn saved_mini_pill_width(&self) -> f64 {
        self.snapshot()
            .and_then(|s| s.mini_width)
            .map(|w| clamp_mini_pill_width(f64::from(w)))
            .unwrap_or(MINI_PILL_WIDTH_DEFAULT)
    }

    pub fn capture_bounds(&self, win: &WebviewWindow) {
        if win.is_minimized().unwrap_or(false) || !win.is_visible().unwrap_or(false) {
            return;
        }
        let max = win.is_maximized().unwrap_or(false);
        let mut guard = lock_unpoison(&self.inner.state);
        let (prev_mini_x, prev_mini_y, prev_mini_w) = guard
            .map(|s| (s.mini_x, s.mini_y, s.mini_width))
            .unwrap_or((None, None, None));
        if max {
            if let Some(ref mut s) = *guard {
                s.maximized = true;
            }
        } else if let (Ok(pos), Ok(size)) = (win.outer_position(), win.inner_size()) {
            if is_valid_window_bounds(size.width, size.height) {
                *guard = Some(SavedWindowState {
                    x: pos.x,
                    y: pos.y,
                    width: size.width,
                    height: size.height,
                    maximized: false,
                    mini_x: prev_mini_x,
                    mini_y: prev_mini_y,
                    mini_width: prev_mini_w,
                });
            }
        }
    }

    /// Lightweight position update for `WindowEvent::Moved(pos)` during window drags: uses the
    /// event's coordinates directly without invoking cross-layer `outer_position`/`scale_factor`/
    /// `inner_size` queries on every drag pixel.
    fn capture_mini_moved_position(&self, x: i32, y: i32) {
        if let Some(ref mut s) = *lock_unpoison(&self.inner.state) {
            s.mini_x = Some(x);
            s.mini_y = Some(y);
        }
    }

    /// Saves the stationary pill anchor position & logical pill width.
    fn capture_mini_position_and_width(&self, mini_win: &WebviewWindow) {
        let Ok(pos) = mini_win.outer_position() else {
            return;
        };
        let scale = self.set_mini_scale(mini_win.scale_factor().unwrap_or(1.0));
        let pill_w = mini_win.inner_size().ok().map(|sz| {
            let logical_w = (sz.width as f64) / scale;
            clamp_mini_pill_width(logical_w - MINI_PAD_X * 2.0) as u32
        });

        if let Some(ref mut s) = *lock_unpoison(&self.inner.state) {
            s.mini_x = Some(pos.x);
            s.mini_y = Some(pos.y);
            if let Some(w) = pill_w {
                s.mini_width = Some(w);
            }
        }
    }

    fn persist_now(&self) {
        if let (Some(ref path), Some(snapshot)) = (&self.inner.state_path, self.snapshot()) {
            save_window_state(path, snapshot);
        }
    }

    fn schedule_persist(&self) {
        let Some(path) = self.inner.state_path.clone() else {
            return;
        };
        self.inner.save_seq.fetch_add(1, Ordering::SeqCst);
        if self.inner.save_running.swap(true, Ordering::SeqCst) {
            return;
        }
        let ctrl = self.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                let seen = ctrl.inner.save_seq.load(Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(600)).await;
                if ctrl.inner.save_seq.load(Ordering::SeqCst) != seen {
                    continue;
                }
                if let Some(snapshot) = ctrl.snapshot() {
                    save_window_state(&path, snapshot);
                }
                ctrl.inner.save_running.store(false, Ordering::SeqCst);
                if ctrl.inner.save_seq.load(Ordering::SeqCst) == seen
                    || ctrl.inner.save_running.swap(true, Ordering::SeqCst)
                {
                    break;
                }
            }
        });
    }

    /// Resets per-open queue session state while preserving the warm parked `mini-queue` HWND,
    /// `queue_ready`, and `queue_suspended` flags across `Main <-> Mini` re-entries.
    fn reset_queue_session_flags(&self) {
        self.inner.queue_open.store(false, Ordering::SeqCst);
        self.inner.queue_closing.store(false, Ordering::SeqCst);
        self.inner.queue_animate_acked.store(false, Ordering::SeqCst);
        self.inner.queue_op_gen.fetch_add(1, Ordering::SeqCst);
    }

    fn reset_queue_flags(&self) {
        self.reset_queue_session_flags();
        self.inner.queue_side_up.store(false, Ordering::SeqCst);
        self.inner.queue_ready.store(false, Ordering::SeqCst);
        self.inner.queue_suspended.store(false, Ordering::SeqCst);
        self.inner.queue_hwnd.store(0, Ordering::SeqCst);
        self.inner.queue_suspend_gen.fetch_add(1, Ordering::SeqCst);
    }

    fn emit_queue_state(&self, app: &AppHandle, open: bool, side: QueueSide, reduced_motion: bool) {
        let payload = MiniQueueEvent {
            open,
            side,
            reduced_motion,
        };
        let _ = app.emit_to(MINI_WINDOW_LABEL, MINI_QUEUE_STATE_EVENT, payload);
        let _ = app.emit_to(MINI_QUEUE_WINDOW_LABEL, MINI_QUEUE_STATE_EVENT, payload);
    }

    fn push_player_snapshot_to_queue(&self, app: &AppHandle) {
        if let Some(state) = app.try_state::<crate::ipc::AppState>() {
            let player_state = state.player.state();
            let airplay_state = state.player.airplay_state();
            let _ = app.emit_to(MINI_QUEUE_WINDOW_LABEL, "player:changed", player_state);
            let _ = app.emit_to(MINI_QUEUE_WINDOW_LABEL, "airplay:changed", airplay_state);
        }
    }

    /// Resolves monitor work area `(wa_top, wa_bottom)` for the pill center at `(mini_x, mini_y, mini_w)`.
    fn resolve_work_area_y(
        &self,
        mini_win: &WebviewWindow,
        mini_x: i32,
        mini_y: i32,
        mini_w: i32,
        scale: f64,
    ) -> (i32, i32) {
        #[cfg(windows)]
        if let Some(bounds) = work_area_y_for_mini_rect(mini_x, mini_y, mini_w, scale) {
            return bounds;
        }
        let _ = (mini_x, mini_y, mini_w, scale);
        if let Some(m) = mini_win
            .current_monitor()
            .ok()
            .flatten()
            .or_else(|| mini_win.available_monitors().ok().and_then(|v| v.into_iter().next()))
        {
            let wa = m.work_area();
            (wa.position.y, wa.position.y + wa.size.height as i32)
        } else {
            (0, 1040)
        }
    }

    #[cfg(windows)]
    fn apply_live_queue_side_flip(&self, app: &AppHandle, cur_side: QueueSide, next_side: QueueSide) {
        if self.inner.queue_open.load(Ordering::SeqCst) && next_side != cur_side {
            self.set_queue_side(next_side);
            crate::mini_backdrop::set_queue_side_on_ui_thread(next_side == QueueSide::Up);
            self.emit_queue_state(app, true, next_side, false);
        }
    }

    fn emit_queue_open_refresh(&self, app: &AppHandle, reduced_motion: bool) {
        let side = self.queue_side();
        self.push_player_snapshot_to_queue(app);
        let _ = app.emit_to(
            MINI_QUEUE_WINDOW_LABEL,
            MINI_QUEUE_STATE_EVENT,
            MiniQueueEvent {
                open: true,
                side,
                reduced_motion,
            },
        );
    }

    /// Synchronizes `mini-queue` position in lockstep with `mini-player` during live drag,
    /// flipping `QueueSide` cleanly if dragged into the opposite screen edge.
    #[cfg(windows)]
    fn sync_queue_position_on_move(&self, app: &AppHandle, mini_win: &WebviewWindow, x: i32, y: i32) {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            IsWindow, SetWindowPos, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
        };

        let q_raw = self.inner.queue_hwnd.load(Ordering::SeqCst);
        if q_raw == 0 {
            return;
        }
        let q_hwnd = HWND(q_raw as *mut core::ffi::c_void);
        if !unsafe { IsWindow(Some(q_hwnd)).as_bool() } {
            return;
        }
        let scale = self.mini_scale();
        let mini_w = mini_win
            .hwnd()
            .ok()
            .and_then(get_hwnd_rect)
            .map(|(_, _, w, _)| w)
            .unwrap_or_else(|| {
                ((self.saved_mini_pill_width() + MINI_PAD_X * 2.0) * scale).round() as i32
            });
        let (wa_top, wa_bottom) = self.resolve_work_area_y(mini_win, x, y, mini_w, scale);
        let cur_side = self.queue_side();
        let (next_side, next_q_y) =
            compute_queue_placement(y, scale, wa_top, wa_bottom, Some(cur_side));
        unsafe {
            let _ = SetWindowPos(
                q_hwnd,
                None,
                x,
                next_q_y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        self.apply_live_queue_side_flip(app, cur_side, next_side);
    }

    #[cfg(not(windows))]
    fn sync_queue_position_on_move(&self, _: &AppHandle, _: &WebviewWindow, _: i32, _: i32) {}

    /// Resizes & repositions `mini-queue` when `mini-player` moves onto a monitor with a different DPI.
    /// Uses `new_width_phys` from `WindowEvent::ScaleFactorChanged` (`WM_DPICHANGED`) because
    /// `get_hwnd_rect(mini_hwnd)` still reflects the old DPI's physical width before the resize settles.
    #[cfg(windows)]
    fn sync_queue_on_scale_change(
        &self,
        app: &AppHandle,
        mini_win: &WebviewWindow,
        scale: f64,
        new_width_phys: i32,
    ) {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::IsWindow;

        let Ok(mini_hwnd) = mini_win.hwnd() else {
            return;
        };
        let Some((mx, my, cur_w, _)) = get_hwnd_rect(mini_hwnd) else {
            return;
        };
        let mw = if new_width_phys > 0 {
            new_width_phys
        } else {
            cur_w
        };
        let pill_w_logical = ((mw as f64) / scale - MINI_PAD_X * 2.0)
            .clamp(MINI_PILL_WIDTH_MIN, MINI_PILL_WIDTH_MAX);

        let q_raw = self.inner.queue_hwnd.load(Ordering::SeqCst);
        if q_raw != 0 {
            let q_hwnd = HWND(q_raw as *mut core::ffi::c_void);
            if unsafe { IsWindow(Some(q_hwnd)).as_bool() } {
                let (wa_top, wa_bottom) = self.resolve_work_area_y(mini_win, mx, my, mw, scale);
                let cur_side = self.queue_side();
                let preferred = self.inner.queue_open.load(Ordering::SeqCst).then_some(cur_side);
                let (next_side, next_q_y) =
                    compute_queue_placement(my, scale, wa_top, wa_bottom, preferred);
                let q_h_phys = (MINI_QUEUE_WINDOW_HEIGHT * scale).round() as i32;
                set_hwnd_bounds(q_hwnd, mx, next_q_y, mw, q_h_phys);
                self.apply_live_queue_side_flip(app, cur_side, next_side);
            }
        }
        self.sync_both_backdrops(app, pill_w_logical, scale);
    }

    #[cfg(not(windows))]
    fn sync_queue_on_scale_change(&self, _: &AppHandle, _: &WebviewWindow, _: f64, _: i32) {}

    /// Unified open/animate/close controller for the separate owned `mini-queue` window.
    ///
    /// Contract (aligned with `MiniApp.tsx` and `MiniQueueApp.tsx`):
    /// 1. `(open = true, animate_only != true)`: ensures `mini-queue` exists & ready, resumes
    ///    WebView2 if suspended, positions via `compute_queue_placement`, shows via
    ///    `SW_SHOWNOACTIVATE` (WinRT visual still hidden at opacity 0), and emits `mini:queueState`
    ///    `{ open: true, side, reducedMotion }` to BOTH windows.
    /// 2. `(open = true, animate_only = true)`: launches fused WinRT enter animation only (no re-emit).
    /// 3. `(open = false, animate_only = true)`: idempotent close start — clears `queue_open`
    ///    immediately (click-through + seekbar un-tuck), launches WinRT exit animation, emits
    ///    `mini:queueState` `{ open: false, side, reducedMotion }` to BOTH windows, and arms a 350ms
    ///    finalize fallback.
    /// 4. `(open = false, animate_only != true)`: finalizes close — hides WinRT visual + `SW_HIDE` +
    ///    click-through + marks WebView2 inactive & schedules 15s `TrySuspend()`.
    pub async fn set_queue_open(
        &self,
        app: &AppHandle,
        open: bool,
        animate_only: bool,
        reduced_motion: bool,
    ) -> MiniQueueState {
        if !self.is_mini() {
            return MiniQueueState {
                open: false,
                side: QueueSide::Down,
            };
        }

        if open && animate_only {
            let side = self.queue_side();
            if self.is_queue_open() {
                self.inner.queue_animate_acked.store(true, Ordering::SeqCst);
                self.animate_queue_backdrop_sync(app, true, side == QueueSide::Up, reduced_motion)
                    .await;
                return MiniQueueState { open: true, side };
            }
            return MiniQueueState { open: false, side };
        }

        if !open && animate_only {
            let side = self.queue_side();
            let was_open = self.inner.queue_open.swap(false, Ordering::SeqCst);
            if !was_open {
                if !self.inner.queue_closing.load(Ordering::SeqCst) {
                    // Cancel any in-flight `set_queue_open(true)` awaiting build/ready/resume
                    // without disturbing an active close's 350ms fallback timer.
                    self.inner.queue_op_gen.fetch_add(1, Ordering::SeqCst);
                }
                return MiniQueueState { open: false, side };
            }
            let op = self.inner.queue_op_gen.fetch_add(1, Ordering::SeqCst) + 1;
            let gen = self.inner.mini_gen.load(Ordering::SeqCst);
            self.inner.queue_closing.store(true, Ordering::SeqCst);
            self.animate_queue_backdrop(app, false, side == QueueSide::Up, reduced_motion);
            self.emit_queue_state(app, false, side, reduced_motion);

            // Safety fallback: if `mini-queue` fails to send finalize within 350ms, hide cleanly.
            let ctrl_fb = self.clone();
            let app_fb = app.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(QUEUE_CLOSE_FINALIZE_FALLBACK).await;
                if ctrl_fb.inner.mini_gen.load(Ordering::SeqCst) == gen
                    && ctrl_fb.inner.queue_op_gen.load(Ordering::SeqCst) == op
                    && !ctrl_fb.is_queue_open()
                {
                    let _ = ctrl_fb.finalize_queue_close_if_closing(&app_fb, reduced_motion);
                }
            });

            return MiniQueueState { open: false, side };
        }

        if !open {
            return self.finalize_queue_close_if_closing(app, reduced_motion);
        }

        // Open (`open == true && !animate_only`)
        let gen = self.inner.mini_gen.load(Ordering::SeqCst);
        let op = self.inner.queue_op_gen.fetch_add(1, Ordering::SeqCst) + 1;
        // Cancel any pending idle suspend immediately.
        self.inner.queue_suspend_gen.fetch_add(1, Ordering::SeqCst);
        self.inner.queue_closing.store(false, Ordering::SeqCst);
        self.inner.queue_animate_acked.store(false, Ordering::SeqCst);

        let Some(q_win) = self.ensure_queue_window(app, gen).await else {
            return MiniQueueState {
                open: false,
                side: self.queue_side(),
            };
        };

        // Wait for `mini_queue_ready()` if `mini-queue` was just built on demand.
        if !self.inner.queue_ready.load(Ordering::SeqCst) {
            let notified = self.inner.queue_ready_notify.notified();
            if !self.inner.queue_ready.load(Ordering::SeqCst) {
                let _ = tokio::time::timeout(QUEUE_READY_TIMEOUT, notified).await;
            }
        }

        // Abort if mini mode exited or a newer close superseded this open while awaiting.
        if self.abort_if_stale_queue_open(app, &q_win, gen, op) {
            return self.queue_state();
        }

        let Some(mini_win) = app.get_webview_window(MINI_WINDOW_LABEL) else {
            return MiniQueueState {
                open: false,
                side: self.queue_side(),
            };
        };

        let was_suspended = self.inner.queue_suspended.load(Ordering::SeqCst);
        self.resume_queue_webview_sync(&q_win).await;
        #[cfg(windows)]
        if was_suspended {
            tokio::time::sleep(QUEUE_POST_RESUME_SETTLE).await;
        }
        let _ = was_suspended;

        if self.abort_if_stale_queue_open(app, &q_win, gen, op) {
            return self.queue_state();
        }

        let scale = self.set_mini_scale(mini_win.scale_factor().unwrap_or(1.0));
        let (mx, my, mw) = self.mini_window_physical_rect(&mini_win, scale);

        let (wa_top, wa_bottom) = self.resolve_work_area_y(&mini_win, mx, my, mw, scale);
        let (side, q_win_y) = compute_queue_placement(my, scale, wa_top, wa_bottom, None);
        let q_win_h = (MINI_QUEUE_WINDOW_HEIGHT * scale).round() as i32;
        let pill_w_logical = ((mw as f64) / scale - MINI_PAD_X * 2.0)
            .clamp(MINI_PILL_WIDTH_MIN, MINI_PILL_WIDTH_MAX);

        self.set_queue_side(side);
        self.inner.queue_open.store(true, Ordering::SeqCst);
        self.inner.queue_closing.store(false, Ordering::SeqCst);

        self.sync_queue_backdrop(app, pill_w_logical, scale);

        #[cfg(windows)]
        if let Ok(q_hwnd) = q_win.hwnd() {
            show_queue_hwnd_no_activate(q_hwnd, mx, q_win_y, mw, q_win_h);
        }
        #[cfg(not(windows))]
        {
            let _ = (q_win_y, q_win_h);
            let _ = q_win.show();
        }

        if self.inner.native_blur.load(Ordering::SeqCst) {
            let _ = q_win.eval("document.documentElement.dataset.nativeBlur = '';");
        }
        self.push_player_snapshot_to_queue(app);
        self.emit_queue_state(app, true, side, reduced_motion);

        // If `mini-queue` just woke from `TrySuspend()`, schedule one lightweight safety retry
        // in case WebView2 needed an extra frame before its JS listener ran.
        #[cfg(windows)]
        if was_suspended {
            let ctrl_retry = self.clone();
            let app_retry = app.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(QUEUE_POST_RESUME_RETRY).await;
                if ctrl_retry.inner.mini_gen.load(Ordering::SeqCst) == gen
                    && ctrl_retry.inner.queue_op_gen.load(Ordering::SeqCst) == op
                    && ctrl_retry.is_queue_open()
                    && !ctrl_retry.inner.queue_animate_acked.load(Ordering::SeqCst)
                {
                    ctrl_retry.emit_queue_open_refresh(&app_retry, reduced_motion);
                }
            });
        }

        MiniQueueState { open: true, side }
    }

    /// Finalizes an active close transition ONLY if `queue_closing` is currently armed.
    /// Prevents a stale `transitionend` finalize IPC from hiding a freshly re-opened queue!
    fn finalize_queue_close_if_closing(
        &self,
        app: &AppHandle,
        reduced_motion: bool,
    ) -> MiniQueueState {
        if !self.inner.queue_closing.swap(false, Ordering::SeqCst) {
            return self.queue_state();
        }
        self.force_finalize_queue_close(app, reduced_motion)
    }

    /// Unconditionally hides `mini-queue`, resets close flags, and schedules idle `TrySuspend()`.
    /// Used both after `queue_closing` passes and on OS `WindowEvent::CloseRequested` (Alt+F4).
    fn force_finalize_queue_close(&self, app: &AppHandle, reduced_motion: bool) -> MiniQueueState {
        let side = self.queue_side();
        let was_open = self.inner.queue_open.swap(false, Ordering::SeqCst);
        self.inner.queue_closing.store(false, Ordering::SeqCst);
        self.inner.queue_op_gen.fetch_add(1, Ordering::SeqCst);

        self.hide_queue_backdrop(app);

        if let Some(q_win) = app.get_webview_window(MINI_QUEUE_WINDOW_LABEL) {
            #[cfg(windows)]
            if let Ok(q_hwnd) = q_win.hwnd() {
                set_hwnd_click_through(q_hwnd, true);
                hide_queue_hwnd(q_hwnd);
            }
            #[cfg(not(windows))]
            let _ = q_win.hide();

            if self.inner.queue_ready.load(Ordering::SeqCst) {
                self.mark_queue_inactive(&q_win);
                let gen = self.inner.mini_gen.load(Ordering::SeqCst);
                self.schedule_queue_suspend(app, gen, QUEUE_CLOSE_SUSPEND_DELAY);
            }
        }

        if was_open {
            self.emit_queue_state(app, false, side, reduced_motion);
        }

        MiniQueueState { open: false, side }
    }

    pub fn notify_queue_ready(&self, app: &AppHandle) {
        if !self.is_mini() {
            return;
        }
        self.inner.queue_ready.store(true, Ordering::SeqCst);
        if self.inner.native_blur.load(Ordering::SeqCst) {
            if let Some(q_win) = app.get_webview_window(MINI_QUEUE_WINDOW_LABEL) {
                let _ = q_win.eval("document.documentElement.dataset.nativeBlur = '';");
            }
        }
        self.inner.queue_ready_notify.notify_waiters();

        // Pre-warm completed while closed: mark inactive and suspend after 3s grace (~2-5 MB idle RAM).
        if !self.is_queue_open() && !self.inner.queue_closing.load(Ordering::SeqCst) {
            if let Some(q_win) = app.get_webview_window(MINI_QUEUE_WINDOW_LABEL) {
                self.mark_queue_inactive(&q_win);
                let gen = self.inner.mini_gen.load(Ordering::SeqCst);
                self.schedule_queue_suspend(app, gen, QUEUE_PREWARM_SUSPEND_DELAY);
            }
        }
    }

    fn schedule_queue_prewarm(&self, app: &AppHandle, gen: u64) {
        if self.inner.queue_hwnd.load(Ordering::SeqCst) != 0
            && app.get_webview_window(MINI_QUEUE_WINDOW_LABEL).is_some()
        {
            return;
        }
        let ctrl = self.clone();
        let app_clone = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(QUEUE_PREWARM_DELAY).await;
            if ctrl.inner.mini_gen.load(Ordering::SeqCst) != gen || !ctrl.is_mini() {
                return;
            }
            let _ = ctrl.ensure_queue_window(&app_clone, gen).await;
        });
    }

    async fn ensure_queue_window(&self, app: &AppHandle, gen: u64) -> Option<WebviewWindow> {
        if self.inner.mini_gen.load(Ordering::SeqCst) != gen || !self.is_mini() {
            return None;
        }
        // Fast path: already built and alive.
        if self.inner.queue_hwnd.load(Ordering::SeqCst) != 0 {
            if let Some(existing) = app.get_webview_window(MINI_QUEUE_WINDOW_LABEL) {
                return Some(existing);
            }
        }

        let _guard = self.inner.queue_build_lock.lock().await;
        if self.inner.mini_gen.load(Ordering::SeqCst) != gen || !self.is_mini() {
            return None;
        }
        if let Some(existing) = app.get_webview_window(MINI_QUEUE_WINDOW_LABEL) {
            #[cfg(windows)]
            if let Ok(h) = existing.hwnd() {
                self.inner.queue_hwnd.store(h.0 as isize, Ordering::SeqCst);
            }
            return Some(existing);
        }

        self.inner.queue_ready.store(false, Ordering::SeqCst);
        self.inner.queue_suspended.store(false, Ordering::SeqCst);

        let app_for_build = app.clone();
        let ctrl_for_build = self.clone();
        let built = tauri::async_runtime::spawn_blocking(move || {
            ctrl_for_build.build_queue_window(&app_for_build, gen)
        })
        .await;

        match built {
            Ok(Ok(win)) => Some(win),
            Ok(Err(err)) => {
                log::warn!("Failed to create owned mini-queue window: {err}");
                None
            }
            Err(err) => {
                log::warn!("Mini-queue build task failed: {err}");
                None
            }
        }
    }

    fn abort_if_stale_queue_open(
        &self,
        app: &AppHandle,
        q_win: &WebviewWindow,
        gen: u64,
        op: u64,
    ) -> bool {
        if self.inner.mini_gen.load(Ordering::SeqCst) == gen
            && self.is_mini()
            && self.inner.queue_op_gen.load(Ordering::SeqCst) == op
        {
            return false;
        }
        if self.inner.mini_gen.load(Ordering::SeqCst) == gen
            && self.is_mini()
            && !self.is_queue_open()
            && !self.inner.queue_closing.load(Ordering::SeqCst)
            && self.inner.queue_ready.load(Ordering::SeqCst)
        {
            self.mark_queue_inactive(q_win);
            self.schedule_queue_suspend(app, gen, QUEUE_CLOSE_SUSPEND_DELAY);
        }
        true
    }

    fn mini_window_physical_rect(&self, mini_win: &WebviewWindow, scale: f64) -> (i32, i32, i32) {
        let fallback_w = || ((self.saved_mini_pill_width() + MINI_PAD_X * 2.0) * scale).round() as i32;
        #[cfg(windows)]
        {
            mini_win
                .hwnd()
                .ok()
                .and_then(get_hwnd_rect)
                .map(|(x, y, w, _)| (x, y, w))
                .unwrap_or_else(|| (0, 0, fallback_w()))
        }
        #[cfg(not(windows))]
        {
            let pos = mini_win
                .outer_position()
                .unwrap_or(PhysicalPosition::new(0, 0));
            let w = mini_win
                .outer_size()
                .map(|s| s.width as i32)
                .unwrap_or_else(fallback_w);
            (pos.x, pos.y, w)
        }
    }

    fn clear_queue_runtime_state(&self, app: &AppHandle, bump_op_gen: bool) -> bool {
        let was_open = self.inner.queue_open.swap(false, Ordering::SeqCst);
        self.inner.queue_closing.store(false, Ordering::SeqCst);
        self.inner.queue_ready.store(false, Ordering::SeqCst);
        self.inner.queue_suspended.store(false, Ordering::SeqCst);
        self.inner.queue_hwnd.store(0, Ordering::SeqCst);
        if bump_op_gen {
            self.inner.queue_op_gen.fetch_add(1, Ordering::SeqCst);
        }
        self.inner.queue_suspend_gen.fetch_add(1, Ordering::SeqCst);
        self.detach_queue_backdrop(app);
        was_open
    }

    fn emit_queue_closed_to_pill(&self, app: &AppHandle, side: QueueSide) {
        let _ = app.emit_to(
            MINI_WINDOW_LABEL,
            MINI_QUEUE_STATE_EVENT,
            MiniQueueEvent {
                open: false,
                side,
                reduced_motion: true,
            },
        );
    }

    fn build_queue_window(&self, app: &AppHandle, gen: u64) -> tauri::Result<WebviewWindow> {
        let Some(mini_win) = app.get_webview_window(MINI_WINDOW_LABEL) else {
            return Err(tauri::Error::AssetNotFound(MINI_WINDOW_LABEL.into()));
        };
        if self.inner.mini_gen.load(Ordering::SeqCst) != gen || !self.is_mini() {
            return Err(tauri::Error::WindowNotFound);
        }

        let scale = self.set_mini_scale(mini_win.scale_factor().unwrap_or(1.0));
        let (mx, my, mw) = self.mini_window_physical_rect(&mini_win, scale);
        let pill_w = clamp_mini_pill_width((mw as f64) / scale - MINI_PAD_X * 2.0);
        let (wa_top, wa_bottom) = self.resolve_work_area_y(&mini_win, mx, my, mw, scale);
        let (init_side, init_q_y) = compute_queue_placement(my, scale, wa_top, wa_bottom, None);

        let builder = transparent_mini_window_builder(
            app,
            MINI_QUEUE_WINDOW_LABEL,
            "mini-queue.html",
            "/mini-queue.html",
            pill_w + MINI_QUEUE_PAD_X * 2.0,
            MINI_QUEUE_WINDOW_HEIGHT,
            true,
        )
        .focused(false);

        #[cfg(windows)]
        let builder = builder.owner(&mini_win)?;

        let q_win = builder.build()?;

        if self.inner.mini_gen.load(Ordering::SeqCst) != gen || !self.is_mini() {
            let _ = q_win.destroy();
            return Err(tauri::Error::WindowNotFound);
        }

        self.set_queue_side(init_side);

        #[cfg(windows)]
        let q_h_phys = (MINI_QUEUE_WINDOW_HEIGHT * scale).round() as i32;

        #[cfg(windows)]
        let q_hwnd_raw = if let Ok(hwnd) = q_win.hwnd() {
            set_hwnd_bounds(hwnd, mx, init_q_y, mw, q_h_phys);
            set_hwnd_click_through(hwnd, true);
            self.inner.queue_hwnd.store(hwnd.0 as isize, Ordering::SeqCst);
            hwnd.0 as isize
        } else {
            0
        };
        #[cfg(not(windows))]
        let q_hwnd_raw: isize = {
            let _ = init_q_y;
            0
        };

        #[cfg(windows)]
        configure_mini_queue_webview(&q_win, self.clone(), app.clone(), q_hwnd_raw);

        #[cfg(windows)]
        self.attach_queue_backdrop(app, &q_win, pill_w, scale, gen);

        #[cfg(windows)]
        self.prewarm_queue_gpu_blur(app, q_hwnd_raw, mx, init_q_y, mw, q_h_phys, gen);

        let ctrl_ev = self.clone();
        let app_ev = app.clone();
        q_win.on_window_event(move |event| match event {
            WindowEvent::CloseRequested { api, .. } => {
                let quitting = app_ev
                    .try_state::<crate::ipc::AppState>()
                    .is_some_and(|s| s.suspend.is_quitting());
                if !quitting {
                    api.prevent_close();
                    ctrl_ev.force_finalize_queue_close(&app_ev, false);
                }
            }
            WindowEvent::Destroyed
                if q_hwnd_raw == 0
                    || ctrl_ev.inner.queue_hwnd.load(Ordering::SeqCst) == q_hwnd_raw =>
            {
                let side = ctrl_ev.queue_side();
                if ctrl_ev.clear_queue_runtime_state(&app_ev, false) {
                    ctrl_ev.emit_queue_closed_to_pill(&app_ev, side);
                }
            }
            _ => {}
        });

        Ok(q_win)
    }

    /// Forces DWM to compile & allocate the GPU `HostBackdropBrush` blur target for `mini-queue`
    /// behind `DWMWA_CLOAK = TRUE` for 2 vsync frames while `queue_build_lock` is held, then parks
    /// `mini-queue` hidden and uncloaked so the VERY FIRST user open has 0ms blur shader lag.
    #[cfg(windows)]
    #[allow(clippy::too_many_arguments)]
    fn prewarm_queue_gpu_blur(
        &self,
        app: &AppHandle,
        q_hwnd_raw: isize,
        mx: i32,
        init_q_y: i32,
        mw: i32,
        q_h_phys: i32,
        gen: u64,
    ) {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::Graphics::Dwm::DwmFlush;
        use windows::Win32::UI::WindowsAndMessaging::IsWindow;

        if !self.inner.native_blur.load(Ordering::SeqCst)
            || q_hwnd_raw == 0
            || self.is_queue_open()
        {
            return;
        }

        let armed = Arc::new(AtomicBool::new(false));
        let armed_ui = Arc::clone(&armed);
        let ctrl_arm = self.clone();
        Self::run_on_main_sync(app, move || {
            let q_hwnd = HWND(q_hwnd_raw as *mut core::ffi::c_void);
            let still_valid = ctrl_arm.inner.mini_gen.load(Ordering::SeqCst) == gen
                && ctrl_arm.is_mini()
                && !ctrl_arm.is_queue_open()
                && ctrl_arm.inner.queue_hwnd.load(Ordering::SeqCst) == q_hwnd_raw
                && unsafe { IsWindow(Some(q_hwnd)).as_bool() };
            if !still_valid {
                return;
            }
            let _ = crate::suspend::set_hwnd_transitions_disabled(q_hwnd, true);
            let _ = crate::suspend::set_hwnd_cloaked(q_hwnd, true);
            set_hwnd_click_through(q_hwnd, true);
            crate::mini_backdrop::prime_queue_on_ui_thread(true);
            show_queue_hwnd_no_activate(q_hwnd, mx, init_q_y, mw, q_h_phys);
            armed_ui.store(true, Ordering::SeqCst);
        });

        if !armed.load(Ordering::SeqCst) {
            return;
        }

        for _ in 0..2 {
            if self.inner.mini_gen.load(Ordering::SeqCst) != gen
                || !self.is_mini()
                || self.is_queue_open()
            {
                break;
            }
            if unsafe { DwmFlush() }.is_err() {
                std::thread::sleep(Duration::from_millis(8));
            }
        }

        let ctrl_done = self.clone();
        Self::run_on_main_sync(app, move || {
            let q_hwnd = HWND(q_hwnd_raw as *mut core::ffi::c_void);
            if !unsafe { IsWindow(Some(q_hwnd)).as_bool() } {
                return;
            }
            crate::mini_backdrop::prime_queue_on_ui_thread(false);
            if !ctrl_done.is_queue_open() && !ctrl_done.inner.queue_closing.load(Ordering::SeqCst) {
                hide_queue_hwnd(q_hwnd);
            }
            let _ = crate::suspend::set_hwnd_cloaked(q_hwnd, false);
        });
    }

    #[cfg(windows)]
    fn on_queue_process_failed(&self, app: &AppHandle, q_hwnd_raw: isize) {
        if q_hwnd_raw != 0 && self.inner.queue_hwnd.load(Ordering::SeqCst) != q_hwnd_raw {
            return;
        }
        let gen = self.inner.mini_gen.load(Ordering::SeqCst);
        let side = self.queue_side();
        let was_open = self.clear_queue_runtime_state(app, true);
        if let Some(q_win) = app.get_webview_window(MINI_QUEUE_WINDOW_LABEL) {
            let _ = q_win.destroy();
        }
        if was_open {
            self.emit_queue_closed_to_pill(app, side);
        }
        if self.is_mini() {
            let ctrl = self.clone();
            let app_clone = app.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_millis(500)).await;
                if ctrl.inner.mini_gen.load(Ordering::SeqCst) == gen && ctrl.is_mini() {
                    let _ = ctrl.ensure_queue_window(&app_clone, gen).await;
                }
            });
        }
    }

    fn can_suspend_queue(&self, gen: u64, sgen: u64) -> bool {
        self.inner.queue_suspend_gen.load(Ordering::SeqCst) == sgen
            && self.inner.mini_gen.load(Ordering::SeqCst) == gen
            && !self.is_queue_open()
            && !self.inner.queue_closing.load(Ordering::SeqCst)
            && self.inner.queue_ready.load(Ordering::SeqCst)
    }

    fn can_suspend_mini(&self, gen: u64, sgen: u64) -> bool {
        self.inner.mini_suspend_gen.load(Ordering::SeqCst) == sgen
            && self.inner.mini_gen.load(Ordering::SeqCst) == gen
            && !self.is_mini()
    }

    fn schedule_mini_suspend(&self, app: &AppHandle, gen: u64, delay: Duration) {
        let sgen = self.inner.mini_suspend_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let ctrl = self.clone();
        let app_clone = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(delay).await;
            if !ctrl.can_suspend_mini(gen, sgen) {
                return;
            }
            if let Some(mini_win) = app_clone.get_webview_window(MINI_WINDOW_LABEL) {
                ctrl.try_suspend_mini_webview(&app_clone, &mini_win, gen, sgen);
            }
        });
    }

    fn mark_mini_inactive(&self, win: &WebviewWindow) {
        let ctrl = self.clone();
        crate::suspend::mark_webview_inactive_if(win, move || !ctrl.is_mini());
    }

    fn try_suspend_mini_webview(&self, app: &AppHandle, win: &WebviewWindow, gen: u64, sgen: u64) {
        let ctrl_can = self.clone();
        let ctrl_resume = self.clone();
        let ctrl_stale = self.clone();
        let app_cb = app.clone();
        crate::suspend::try_suspend_webview_guarded(
            win,
            Arc::clone(&self.inner.mini_suspended),
            move || ctrl_can.can_suspend_mini(gen, sgen),
            move || ctrl_resume.inner.mini_hwnd.load(Ordering::SeqCst) != 0,
            || log::debug!("Parked mini-player WebView2 suspended for low idle RAM"),
            move || {
                if ctrl_stale.is_mini() && !ctrl_stale.inner.mini_prepared.load(Ordering::SeqCst) {
                    let cur_gen = ctrl_stale.inner.mini_gen.load(Ordering::SeqCst);
                    let reduced = ctrl_stale.inner.mini_reduced_motion.load(Ordering::SeqCst);
                    let _ = app_cb.emit_to(
                        MINI_WINDOW_LABEL,
                        "mini:prepare",
                        MiniPrepareEvent {
                            reduced_motion: reduced,
                            seq: cur_gen,
                        },
                    );
                }
            },
        );
    }

    async fn resume_mini_webview_sync(&self, win: &WebviewWindow) {
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let tx = Mutex::new(Some(tx));
        if crate::suspend::resume_webview_with(
            win,
            Arc::clone(&self.inner.mini_suspended),
            true,
            false,
            move || {
                if let Some(sender) = lock_unpoison(&tx).take() {
                    let _ = sender.send(());
                }
            },
        ) {
            let _ = tokio::time::timeout(Duration::from_millis(250), rx).await;
        }
    }

    fn schedule_queue_suspend(&self, app: &AppHandle, gen: u64, delay: Duration) {
        let sgen = self.inner.queue_suspend_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let ctrl = self.clone();
        let app_clone = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(delay).await;
            if !ctrl.can_suspend_queue(gen, sgen) {
                return;
            }
            if let Some(q_win) = app_clone.get_webview_window(MINI_QUEUE_WINDOW_LABEL) {
                ctrl.try_suspend_queue_webview(&app_clone, &q_win, gen, sgen);
            }
        });
    }

    fn mark_queue_inactive(&self, win: &WebviewWindow) {
        let ctrl = self.clone();
        crate::suspend::mark_webview_inactive_if(win, move || {
            !ctrl.is_queue_open() && !ctrl.inner.queue_closing.load(Ordering::SeqCst)
        });
    }

    fn try_suspend_queue_webview(&self, app: &AppHandle, win: &WebviewWindow, gen: u64, sgen: u64) {
        let ctrl_can = self.clone();
        let ctrl_resume = self.clone();
        let ctrl_stale = self.clone();
        let app_cb = app.clone();
        crate::suspend::try_suspend_webview_guarded(
            win,
            Arc::clone(&self.inner.queue_suspended),
            move || ctrl_can.can_suspend_queue(gen, sgen),
            move || ctrl_resume.inner.queue_hwnd.load(Ordering::SeqCst) != 0,
            || log::debug!("Mini-queue WebView2 suspended for low idle RAM"),
            move || {
                if ctrl_stale.is_mini()
                    && ctrl_stale.is_queue_open()
                    && !ctrl_stale.inner.queue_animate_acked.load(Ordering::SeqCst)
                {
                    ctrl_stale.emit_queue_open_refresh(&app_cb, false);
                }
            },
        );
    }

    async fn resume_queue_webview_sync(&self, win: &WebviewWindow) {
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let tx = Mutex::new(Some(tx));
        if crate::suspend::resume_webview_with(
            win,
            Arc::clone(&self.inner.queue_suspended),
            true,
            false,
            move || {
                if let Some(sender) = lock_unpoison(&tx).take() {
                    let _ = sender.send(());
                }
            },
        ) {
            let _ = tokio::time::timeout(Duration::from_millis(250), rx).await;
        }
    }

    /// Starts a native ~120Hz Win32 horizontal edge resize loop while the left mouse button is held.
    /// Atomically resizes BOTH `mini-player` and `mini-queue` via `BeginDeferWindowPos` /
    /// `DeferWindowPos` / `EndDeferWindowPos` and updates both Win11 blur targets synchronously.
    #[cfg(windows)]
    pub fn start_mini_resize(&self, app: &AppHandle, left_edge: bool) {
        use windows::Win32::Foundation::{HWND, POINT};
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
        use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, IsWindow};

        if !self.is_mini() || self.inner.resizing.swap(true, Ordering::SeqCst) {
            return;
        }
        let resizing_guard = AtomicFlagGuard(Arc::clone(&self.inner.resizing));
        let Some(win) = app.get_webview_window(MINI_WINDOW_LABEL) else {
            return;
        };
        let Ok(hwnd) = win.hwnd() else {
            return;
        };
        let Some((start_x, _start_y, start_w, _start_h)) = get_hwnd_rect(hwnd) else {
            return;
        };
        let start_cursor_x = unsafe {
            let mut pt = POINT::default();
            if GetCursorPos(&mut pt).is_ok() {
                pt.x
            } else {
                return;
            }
        };

        let scale = self.set_mini_scale(win.scale_factor().unwrap_or(1.0));
        let min_w = ((MINI_PILL_WIDTH_MIN + MINI_PAD_X * 2.0) * scale).round() as i32;
        let max_w = ((MINI_PILL_WIDTH_MAX + MINI_PAD_X * 2.0) * scale).round() as i32;
        let hwnd_raw = hwnd.0 as isize;
        let gen = self.inner.mini_gen.load(Ordering::SeqCst);
        let ctrl = self.clone();
        let app_clone = app.clone();

        tauri::async_runtime::spawn(async move {
            let _resizing_guard = resizing_guard;
            let mut last_x = start_x;
            let mut last_w = start_w;
            loop {
                if ctrl.inner.mini_gen.load(Ordering::SeqCst) != gen || !ctrl.is_mini() {
                    break;
                }
                let (cursor_x, lbutton_down) = unsafe {
                    let down = (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0;
                    if !down {
                        (0, false)
                    } else {
                        let mut pt = POINT::default();
                        if GetCursorPos(&mut pt).is_ok() {
                            (pt.x, true)
                        } else {
                            break;
                        }
                    }
                };
                if !lbutton_down {
                    break;
                }
                let dx = cursor_x - start_cursor_x;
                let (next_x, next_w) = if left_edge {
                    let w_clamped = (start_w - dx).clamp(min_w, max_w);
                    let x_shifted = start_x + (start_w - w_clamped);
                    (x_shifted, w_clamped)
                } else {
                    let w_clamped = (start_w + dx).clamp(min_w, max_w);
                    (start_x, w_clamped)
                };
                if next_x != last_x || next_w != last_w {
                    let resized = {
                        let cur_hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
                        if let Some((_, cur_y, _, cur_h)) = get_hwnd_rect(cur_hwnd) {
                            let q_raw = ctrl.inner.queue_hwnd.load(Ordering::SeqCst);
                            let queue_target = if q_raw != 0 {
                                let q_hwnd = HWND(q_raw as *mut core::ffi::c_void);
                                if unsafe { IsWindow(Some(q_hwnd)).as_bool() } {
                                    get_hwnd_rect(q_hwnd)
                                        .map(|(_, qy, _, qh)| (q_hwnd, next_x, qy, next_w, qh))
                                } else {
                                    None
                                }
                            } else {
                                None
                            };
                            defer_resize_mini_pair(
                                cur_hwnd,
                                (next_x, cur_y, next_w, cur_h),
                                queue_target,
                            );
                            Some(true)
                        } else if !unsafe { IsWindow(Some(cur_hwnd)).as_bool() } {
                            None
                        } else {
                            Some(false)
                        }
                    };
                    match resized {
                        None => break,
                        Some(false) => {
                            tokio::time::sleep(Duration::from_millis(8)).await;
                            continue;
                        }
                        Some(true) => {}
                    }
                    let pill_w_logical = ((next_w as f64) / scale - MINI_PAD_X * 2.0)
                        .clamp(MINI_PILL_WIDTH_MIN, MINI_PILL_WIDTH_MAX);
                    ctrl.sync_both_backdrops(&app_clone, pill_w_logical, scale);
                    last_x = next_x;
                    last_w = next_w;
                }
                tokio::time::sleep(Duration::from_millis(8)).await;
            }
            drop(_resizing_guard);
            if let Some(w) = app_clone.get_webview_window(MINI_WINDOW_LABEL) {
                ctrl.capture_mini_position_and_width(&w);
                ctrl.schedule_persist();
            }
        });
    }

    #[cfg(not(windows))]
    pub fn start_mini_resize(&self, _app: &AppHandle, _left_edge: bool) {}

    pub async fn set_mini_mode(
        &self,
        app: &AppHandle,
        enabled: bool,
        reduced_motion: bool,
        suspend: &SuspendController,
        player: &NativeAudioEngine,
    ) -> bool {
        if enabled {
            self.enter_mini_mode(app, reduced_motion, suspend, player)
                .await
        } else {
            self.exit_mini_mode_smooth(app, suspend, Some(player.state()), reduced_motion)
                .await;
            false
        }
    }

    async fn enter_mini_mode(
        &self,
        app: &AppHandle,
        reduced_motion: bool,
        suspend: &SuspendController,
        player: &NativeAudioEngine,
    ) -> bool {
        if suspend.is_quitting() {
            return false;
        }
        if self.is_mini() {
            if self.inner.mini_uncloaked.load(Ordering::SeqCst) {
                if let Some(win) = app.get_webview_window(MINI_WINDOW_LABEL) {
                    let _ = win.show();
                    crate::suspend::raise_window_topmost(&win, false);
                }
            }
            return true;
        }
        if self.inner.building.swap(true, Ordering::SeqCst) {
            return self.is_mini();
        }
        let _building_guard = AtomicFlagGuard(Arc::clone(&self.inner.building));

        let effective_reduced = reduced_motion || crate::suspend::os_prefers_reduced_motion();
        let pill_width = self.saved_mini_pill_width();

        // 1. Capture latest normal bounds before fading out & hiding `main`.
        let target_pos = if let Some(main_win) = app.get_webview_window("main") {
            self.capture_bounds(&main_win);
            let scale = main_win.scale_factor().unwrap_or(1.0);
            let monitors = main_win.available_monitors().unwrap_or_default();
            let saved_mini = self
                .snapshot()
                .and_then(|s| Some((s.mini_x?, s.mini_y?)));

            match saved_mini {
                Some((mx, my))
                    if is_mini_pill_visible_on_monitors(mx, my, pill_width, scale, &monitors) =>
                {
                    Some((mx, my))
                }
                _ => main_win
                    .current_monitor()
                    .ok()
                    .flatten()
                    .or_else(|| monitors.into_iter().next())
                    .map(|m| {
                        let wa = m.work_area();
                        compute_default_mini_position(
                            wa.position.x,
                            wa.position.y,
                            wa.size.width as i32,
                            pill_width,
                            m.scale_factor(),
                        )
                    }),
            }
        } else {
            None
        };

        let existing_mini = self.reusable_mini_window(app);
        let gen = self.inner.mini_gen.fetch_add(1, Ordering::SeqCst) + 1;
        self.inner.mini_suspend_gen.fetch_add(1, Ordering::SeqCst);
        self.reset_mini_transition_flags();
        self.inner
            .mini_reduced_motion
            .store(effective_reduced, Ordering::SeqCst);
        self.inner.resizing.store(false, Ordering::SeqCst);
        self.inner.mini.store(true, Ordering::SeqCst);

        if let Some(mini_win) = existing_mini {
            // Warm reuse path: `mini-player` (and its shared WinRT Compositor & `mini-queue`) are
            // already built and parked hidden. Run `main`'s fade-out in parallel with lightweight
            // cloaked resume + `"mini:prepare"` (~5ms, zero CreateCoreWebView2Controller contention).
            self.reset_queue_session_flags();
            self.start_main_fade_out_for_mini(app, suspend, gen, effective_reduced)
                .await;
            let prepared_ok = self
                .prepare_existing_mini_window(
                    app,
                    &mini_win,
                    target_pos,
                    pill_width,
                    gen,
                    effective_reduced,
                    player,
                )
                .await;

            if !prepared_ok || self.inner.mini_gen.load(Ordering::SeqCst) != gen || !self.is_mini() {
                drop(_building_guard);
                return false;
            }
            drop(_building_guard);

            self.try_begin_mini_reveal(app, suspend, gen);
            self.arm_mini_prepare_fallback(app, suspend, gen);
            return true;
        }

        // Cold first-open path: fade `main` OUT sequentially on a 100% idle UI thread & GPU FIRST
        // so `CreateCoreWebView2Controller` + `Compositor::new()` NEVER contend with `main`'s fade!
        self.reset_queue_flags();
        self.cloak_and_destroy_mini_window_handles(app);

        let fade_ok = self
            .fade_out_main_for_mini_sync(app, suspend, gen, effective_reduced)
            .await;
        if !fade_ok || self.inner.mini_gen.load(Ordering::SeqCst) != gen || !self.is_mini() {
            drop(_building_guard);
            return false;
        }

        let app_for_build = app.clone();
        let ctrl_for_build = self.clone();
        let suspend_for_build = suspend.clone();
        let player_for_build = player.state();

        let built = tauri::async_runtime::spawn_blocking(move || {
            ctrl_for_build.build_mini_window(
                &app_for_build,
                target_pos,
                pill_width,
                gen,
                &suspend_for_build,
            )
        })
        .await;

        // If an exit/quit superseded this enter while `build_mini_window` was running, ensure no
        // half-built mini window handle leaks before releasing `_building_guard`.
        if self.inner.mini_gen.load(Ordering::SeqCst) != gen || !self.is_mini() {
            if !self.is_mini() {
                self.cloak_and_destroy_mini_window_handles(app);
            }
            drop(_building_guard);
            return false;
        }

        drop(_building_guard);

        match built {
            Ok(Ok(())) => {
                // Fast path: if both `main` fade-out and cloaked `MiniApp` prepare already finished.
                self.try_begin_mini_reveal(app, suspend, gen);
                self.arm_mini_prepare_fallback(app, suspend, gen);
                true
            }
            Ok(Err(err)) => {
                log::warn!("Failed to create transparent mini-player window: {err}");
                self.rollback_failed_mini_enter(app, suspend, player_for_build)
            }
            Err(err) => {
                log::warn!("Mini-player build task failed: {err}");
                self.rollback_failed_mini_enter(app, suspend, player_for_build)
            }
        }
    }

    fn arm_mini_prepare_fallback(
        &self,
        app: &AppHandle,
        suspend: &SuspendController,
        gen: u64,
    ) {
        // Generous safety fallback: never strand the user if `mini.html` hangs, while STILL
        // refusing to reveal bare `PillBackdrop` without `MiniApp`'s `commit: true` ack.
        let ctrl_fb = self.clone();
        let app_fb = app.clone();
        let suspend_fb = suspend.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(MINI_PREPARE_FALLBACK).await;
            if ctrl_fb.inner.mini_gen.load(Ordering::SeqCst) == gen
                && ctrl_fb.is_mini()
                && !ctrl_fb.inner.mini_uncloaked.load(Ordering::SeqCst)
            {
                ctrl_fb.inner.mini_prepared.store(true, Ordering::SeqCst);
                ctrl_fb
                    .inner
                    .mini_main_fade_done
                    .store(true, Ordering::SeqCst);
                ctrl_fb.try_begin_mini_reveal(&app_fb, &suspend_fb, gen);
            }
        });
    }

    fn reusable_mini_window(&self, app: &AppHandle) -> Option<WebviewWindow> {
        let win = app.get_webview_window(MINI_WINDOW_LABEL)?;
        #[cfg(windows)]
        {
            let tracked = self.inner.mini_hwnd.load(Ordering::SeqCst);
            let Ok(hwnd) = win.hwnd() else {
                return None;
            };
            if tracked == 0 || hwnd.0 as isize != tracked {
                return None;
            }
            if !unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(hwnd)).as_bool() } {
                return None;
            }
        }
        Some(win)
    }

    #[allow(clippy::too_many_arguments)]
    async fn prepare_existing_mini_window(
        &self,
        app: &AppHandle,
        mini_win: &WebviewWindow,
        target_pos: Option<(i32, i32)>,
        pill_width: f64,
        gen: u64,
        reduced_motion: bool,
        player: &NativeAudioEngine,
    ) -> bool {
        let was_suspended = self.inner.mini_suspended.load(Ordering::SeqCst);
        self.resume_mini_webview_sync(mini_win).await;
        #[cfg(windows)]
        if was_suspended {
            tokio::time::sleep(MINI_POST_RESUME_SETTLE).await;
        }
        let _ = was_suspended;

        if self.inner.mini_gen.load(Ordering::SeqCst) != gen || !self.is_mini() {
            return false;
        }

        if let Some((tx, ty)) = target_pos {
            if let Some(ref mut s) = *lock_unpoison(&self.inner.state) {
                s.mini_x = Some(tx);
                s.mini_y = Some(ty);
                s.mini_width = Some(pill_width as u32);
            }
        }

        #[cfg(windows)]
        {
            let Ok(hwnd) = mini_win.hwnd() else {
                return false;
            };
            let hwnd_raw = hwnd.0 as isize;
            let ctrl_ui = self.clone();
            let win_ui = mini_win.clone();
            let ok = Self::run_on_main_async(app, move || -> bool {
                use windows::Win32::Foundation::HWND;
                use windows::Win32::UI::WindowsAndMessaging::{
                    IsWindow, SetWindowPos, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
                };
                if ctrl_ui.inner.mini_gen.load(Ordering::SeqCst) != gen || !ctrl_ui.is_mini() {
                    return false;
                }
                let h = HWND(hwnd_raw as *mut core::ffi::c_void);
                if !unsafe { IsWindow(Some(h)).as_bool() } {
                    return false;
                }
                let _ = crate::suspend::set_hwnd_transitions_disabled(h, true);
                let _ = crate::suspend::set_hwnd_cloaked(h, true);
                set_hwnd_click_through(h, true);
                if ctrl_ui.inner.native_blur.load(Ordering::SeqCst) {
                    crate::mini_backdrop::hide_pill_on_ui_thread();
                }
                if let Some((tx, ty)) = target_pos {
                    unsafe {
                        let _ = SetWindowPos(
                            h,
                            None,
                            tx,
                            ty,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
                show_mini_hwnd_no_activate(h);
                let scale = ctrl_ui.set_mini_scale(win_ui.scale_factor().unwrap_or(1.0));
                if ctrl_ui.inner.native_blur.load(Ordering::SeqCst) {
                    let next = BackdropDims::new(pill_width, scale);
                    if ctrl_ui.record_pill_backdrop_sync(next) {
                        crate::mini_backdrop::update_pill_on_ui_thread(
                            next.pill_width(),
                            next.scale(),
                        );
                    }
                }
                true
            })
            .await
            .unwrap_or(false);
            if !ok {
                return false;
            }
        }
        #[cfg(not(windows))]
        {
            if let Some((tx, ty)) = target_pos {
                let _ = mini_win.set_position(PhysicalPosition::new(tx, ty));
            }
            let _ = self.set_mini_scale(mini_win.scale_factor().unwrap_or(1.0));
        }

        if self.inner.mini_gen.load(Ordering::SeqCst) != gen || !self.is_mini() {
            return false;
        }

        let player_state = player.state();
        let airplay_state = player.airplay_state();
        let _ = app.emit_to(MINI_WINDOW_LABEL, "player:changed", player_state);
        let _ = app.emit_to(MINI_WINDOW_LABEL, "airplay:changed", airplay_state);
        let _ = app.emit_to(
            MINI_WINDOW_LABEL,
            "mini:prepare",
            MiniPrepareEvent {
                reduced_motion,
                seq: gen,
            },
        );

        #[cfg(windows)]
        if was_suspended {
            let ctrl_retry = self.clone();
            let app_retry = app.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(MINI_POST_RESUME_RETRY).await;
                if ctrl_retry.inner.mini_gen.load(Ordering::SeqCst) == gen
                    && ctrl_retry.is_mini()
                    && !ctrl_retry.inner.mini_prepared.load(Ordering::SeqCst)
                {
                    if let Some(st) = app_retry.try_state::<crate::ipc::AppState>() {
                        let _ = app_retry.emit_to(
                            MINI_WINDOW_LABEL,
                            "player:changed",
                            st.player.state(),
                        );
                    }
                    let _ = app_retry.emit_to(
                        MINI_WINDOW_LABEL,
                        "mini:prepare",
                        MiniPrepareEvent {
                            reduced_motion,
                            seq: gen,
                        },
                    );
                }
            });
        }

        true
    }

    fn rollback_failed_mini_enter(
        &self,
        app: &AppHandle,
        suspend: &SuspendController,
        player_state: crate::models::PlayerState,
    ) -> bool {
        self.inner.mini.store(false, Ordering::SeqCst);
        self.inner.mini_gen.fetch_add(1, Ordering::SeqCst);
        self.reset_mini_transition_flags();
        let _ = app.emit_to("main", "window:miniMode", false);
        suspend.show_and_resume(app, Some(player_state));
        false
    }

    /// Arms `main` for smooth fade-out (`255 -> 0`) on the UI thread, then runs the non-blocking
    /// `DwmFlush()` alpha ramp either sequentially (`await_completion = true` for cold first mini
    /// build, avoiding `CreateCoreWebView2Controller` contention) or concurrently (`await_completion
    /// = false` for warm parked mini reuse).
    async fn run_main_fade_out_for_mini(
        &self,
        app: &AppHandle,
        suspend: &SuspendController,
        gen: u64,
        reduced_motion: bool,
        await_completion: bool,
    ) -> bool {
        if self.inner.mini_gen.load(Ordering::SeqCst) != gen
            || !self.is_mini()
            || suspend.is_quitting()
        {
            return false;
        }

        if reduced_motion {
            suspend.hide_and_schedule_suspend(app);
            let _ = app.emit_to("main", "window:miniMode", true);
            self.inner.mini_main_fade_done.store(true, Ordering::SeqCst);
            return true;
        }

        #[cfg(windows)]
        {
            use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible};

            let fade_gen = suspend.next_main_fade_gen();
            let app_ui = app.clone();
            let suspend_ui = suspend.clone();
            let prep = Self::run_on_main_async(app, move || -> Option<(isize, u8)> {
                if suspend_ui.is_quitting() || suspend_ui.current_main_fade_gen() != fade_gen {
                    return None;
                }
                let main_win = app_ui.get_webview_window("main")?;
                let hwnd = main_win.hwnd().ok()?;
                let visible = unsafe {
                    IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool()
                };
                if !visible {
                    suspend_ui.hide_after_fade_on_ui_thread(&app_ui, &main_win, fade_gen);
                    return None;
                }
                let _ = crate::suspend::set_hwnd_transitions_disabled(hwnd, true);
                let start_alpha =
                    crate::suspend::ensure_hwnd_layered_alpha_on_ui_thread(hwnd, 255);
                suspend_ui.set_main_layered_active(true);
                Some((hwnd.0 as isize, start_alpha))
            })
            .await
            .flatten();

            let Some((hwnd_raw, start_alpha)) = prep else {
                if self.inner.mini_gen.load(Ordering::SeqCst) == gen && self.is_mini() {
                    let _ = app.emit_to("main", "window:miniMode", true);
                    self.inner.mini_main_fade_done.store(true, Ordering::SeqCst);
                    return true;
                }
                return false;
            };

            let ctrl_fade = self.clone();
            let app_fade = app.clone();
            let suspend_fade = suspend.clone();
            let fade_fut = async move {
                let dur_ms = proportional_fade_duration_ms(start_alpha, 0, MAIN_FADE_OUT_MS);
                let ctrl_check = ctrl_fade.clone();
                let suspend_check = suspend_fade.clone();
                let completed = tauri::async_runtime::spawn_blocking(move || {
                    run_layered_alpha_ramp(hwnd_raw, start_alpha, 0, dur_ms, 0, || {
                        ctrl_check.inner.mini_gen.load(Ordering::SeqCst) == gen
                            && ctrl_check.is_mini()
                            && suspend_check.current_main_fade_gen() == fade_gen
                            && !suspend_check.is_quitting()
                    })
                })
                .await
                .unwrap_or(false);

                if !completed
                    || ctrl_fade.inner.mini_gen.load(Ordering::SeqCst) != gen
                    || !ctrl_fade.is_mini()
                    || suspend_fade.current_main_fade_gen() != fade_gen
                    || suspend_fade.is_quitting()
                {
                    return false;
                }

                let app_hide = app_fade.clone();
                let suspend_hide = suspend_fade.clone();
                let hidden = Self::run_on_main_async(&app_fade, move || {
                    if let Some(main_win) = app_hide.get_webview_window("main") {
                        suspend_hide.hide_after_fade_on_ui_thread(&app_hide, &main_win, fade_gen)
                    } else {
                        true
                    }
                })
                .await
                .unwrap_or(false);

                if hidden
                    && ctrl_fade.inner.mini_gen.load(Ordering::SeqCst) == gen
                    && ctrl_fade.is_mini()
                {
                    let _ = app_fade.emit_to("main", "window:miniMode", true);
                    ctrl_fade
                        .inner
                        .mini_main_fade_done
                        .store(true, Ordering::SeqCst);
                    ctrl_fade.try_begin_mini_reveal(&app_fade, &suspend_fade, gen);
                    return true;
                }
                false
            };

            if await_completion {
                return fade_fut.await;
            }
            tauri::async_runtime::spawn(fade_fut);
            true
        }

        #[cfg(not(windows))]
        {
            let _ = await_completion;
            suspend.hide_and_schedule_suspend(app);
            let _ = app.emit_to("main", "window:miniMode", true);
            self.inner.mini_main_fade_done.store(true, Ordering::SeqCst);
            true
        }
    }

    async fn start_main_fade_out_for_mini(
        &self,
        app: &AppHandle,
        suspend: &SuspendController,
        gen: u64,
        reduced_motion: bool,
    ) {
        let _ = self
            .run_main_fade_out_for_mini(app, suspend, gen, reduced_motion, false)
            .await;
    }

    async fn fade_out_main_for_mini_sync(
        &self,
        app: &AppHandle,
        suspend: &SuspendController,
        gen: u64,
        reduced_motion: bool,
    ) -> bool {
        self.run_main_fade_out_for_mini(app, suspend, gen, reduced_motion, true)
            .await
    }

    /// Smoothly fades `main` in (`start_alpha -> 255`) after `prepare_resume_main_sync`, waiting
    /// 2 vsync frames at `alpha = 0` so WebView2 presents its freshly-resumed surface before rising,
    /// then cleanly strips `WS_EX_LAYERED` and re-enables DWM transitions once settled at `255`.
    async fn fade_in_main_after_resume(
        &self,
        app: &AppHandle,
        suspend: &SuspendController,
        exit_gen: u64,
        latest_state: Option<crate::models::PlayerState>,
        was_suspended: bool,
        reduced_motion: bool,
    ) {
        if self.inner.mini_gen.load(Ordering::SeqCst) != exit_gen
            || self.is_mini()
            || suspend.is_quitting()
        {
            return;
        }

        if reduced_motion {
            suspend.finish_show_main(app, latest_state, was_suspended);
            return;
        }

        #[cfg(windows)]
        {
            use windows::Win32::UI::WindowsAndMessaging::{
                GetWindowLongW, IsIconic, IsWindowVisible, ShowWindow, GWL_EXSTYLE, SW_SHOW,
                WS_EX_LAYERED,
            };

            enum MainFadeInPlan {
                Abort,
                AlreadyOpaque,
                Animate {
                    hwnd_raw: isize,
                    start_alpha: u8,
                    warm_flushes: u8,
                },
            }

            let fade_gen = suspend.next_main_fade_gen();
            let app_ui = app.clone();
            let suspend_ui = suspend.clone();
            let ctrl_ui = self.clone();
            let plan = Self::run_on_main_async(app, move || -> MainFadeInPlan {
                if ctrl_ui.inner.mini_gen.load(Ordering::SeqCst) != exit_gen
                    || ctrl_ui.is_mini()
                    || suspend_ui.current_main_fade_gen() != fade_gen
                    || suspend_ui.is_quitting()
                {
                    return MainFadeInPlan::Abort;
                }
                let Some(main_win) = app_ui.get_webview_window("main") else {
                    return MainFadeInPlan::Abort;
                };
                let Ok(hwnd) = main_win.hwnd() else {
                    let _ = main_win.unminimize();
                    let _ = main_win.show();
                    let _ = main_win.set_focus();
                    return MainFadeInPlan::AlreadyOpaque;
                };
                let _ = crate::suspend::set_hwnd_cloaked(hwnd, false);
                let _ = crate::suspend::set_hwnd_transitions_disabled(hwnd, true);

                let already_visible =
                    unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() };
                if already_visible {
                    let ex = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 };
                    if (ex & WS_EX_LAYERED.0) == 0 {
                        let _ = crate::suspend::set_hwnd_transitions_disabled(hwnd, false);
                        let _ = main_win.set_focus();
                        return MainFadeInPlan::AlreadyOpaque;
                    }
                    // Mid-fade reversal (e.g. rapid Alt+M cancel): resume smoothly from current alpha.
                    let start_alpha =
                        crate::suspend::ensure_hwnd_layered_alpha_on_ui_thread(hwnd, 255);
                    suspend_ui.set_main_layered_active(true);
                    let _ = main_win.set_focus();
                    return MainFadeInPlan::Animate {
                        hwnd_raw: hwnd.0 as isize,
                        start_alpha,
                        warm_flushes: 0,
                    };
                }

                if crate::suspend::ensure_hwnd_layered_alpha_on_ui_thread(hwnd, 0) != 0 {
                    let _ = crate::suspend::set_hwnd_layered_alpha(hwnd, 0);
                }
                suspend_ui.set_main_layered_active(true);
                if unsafe { IsIconic(hwnd).as_bool() } {
                    let _ = main_win.unminimize();
                }
                // SW_SHOW (5) preserves WS_MAXIMIZE (unlike SW_SHOWNOACTIVATE which un-maximizes!).
                unsafe {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                }
                let _ = main_win.set_focus();
                MainFadeInPlan::Animate {
                    hwnd_raw: hwnd.0 as isize,
                    start_alpha: 0,
                    warm_flushes: if was_suspended { 3 } else { 2 },
                }
            })
            .await
            .unwrap_or(MainFadeInPlan::Abort);

            match plan {
                MainFadeInPlan::Abort => {}
                MainFadeInPlan::AlreadyOpaque => {
                    suspend.emit_main_player_state(app, latest_state, was_suspended);
                }
                MainFadeInPlan::Animate {
                    hwnd_raw,
                    start_alpha,
                    warm_flushes,
                } => {
                    suspend.emit_main_player_state(app, latest_state, was_suspended);
                    let dur_ms = proportional_fade_duration_ms(start_alpha, 255, MAIN_FADE_IN_MS);
                    let ctrl_check = self.clone();
                    let suspend_check = suspend.clone();
                    let completed = tauri::async_runtime::spawn_blocking(move || {
                        run_layered_alpha_ramp(
                            hwnd_raw,
                            start_alpha,
                            255,
                            dur_ms,
                            warm_flushes,
                            || {
                                ctrl_check.inner.mini_gen.load(Ordering::SeqCst) == exit_gen
                                    && !ctrl_check.is_mini()
                                    && suspend_check.current_main_fade_gen() == fade_gen
                                    && !suspend_check.is_quitting()
                            },
                        )
                    })
                    .await
                    .unwrap_or(false);

                    if !completed
                        || self.inner.mini_gen.load(Ordering::SeqCst) != exit_gen
                        || self.is_mini()
                        || suspend.current_main_fade_gen() != fade_gen
                        || suspend.is_quitting()
                    {
                        return;
                    }

                    let app_settle = app.clone();
                    let suspend_settle = suspend.clone();
                    let ctrl_settle = self.clone();
                    let _ = Self::run_on_main_async(app, move || {
                        if ctrl_settle.inner.mini_gen.load(Ordering::SeqCst) != exit_gen
                            || ctrl_settle.is_mini()
                            || suspend_settle.current_main_fade_gen() != fade_gen
                            || suspend_settle.is_quitting()
                        {
                            return;
                        }
                        if let Some(main_win) = app_settle.get_webview_window("main") {
                            suspend_settle.restore_main_window_settled_on_ui_thread(&main_win);
                        } else {
                            suspend_settle.set_main_layered_active(false);
                        }
                    })
                    .await;
                }
            }
        }

        #[cfg(not(windows))]
        {
            suspend.finish_show_main(app, latest_state, was_suspended);
        }
    }

    fn build_mini_window(
        &self,
        app: &AppHandle,
        target_pos: Option<(i32, i32)>,
        pill_width: f64,
        gen: u64,
        suspend: &SuspendController,
    ) -> tauri::Result<()> {
        let initial_win_width = pill_width + MINI_PAD_X * 2.0;
        let mut builder = transparent_mini_window_builder(
            app,
            MINI_WINDOW_LABEL,
            "mini.html",
            "/mini.html",
            initial_win_width,
            MINI_WINDOW_HEIGHT,
            false,
        );

        if let Some(icon) = app.default_window_icon().cloned() {
            builder = builder.icon(icon)?;
        }

        let mini_win = builder.build()?;

        if self.inner.mini_gen.load(Ordering::SeqCst) != gen || !self.is_mini() {
            let _ = mini_win.destroy();
            return Err(tauri::Error::WindowNotFound);
        }

        if let Some((tx, ty)) = target_pos {
            let _ = mini_win.set_position(PhysicalPosition::new(tx, ty));
            if let Some(ref mut s) = *lock_unpoison(&self.inner.state) {
                s.mini_x = Some(tx);
                s.mini_y = Some(ty);
                s.mini_width = Some(pill_width as u32);
            }
        }

        self.set_mini_scale(mini_win.scale_factor().unwrap_or(1.0));

        #[cfg(windows)]
        let mini_hwnd_raw = if let Ok(hwnd) = mini_win.hwnd() {
            let raw = hwnd.0 as isize;
            self.inner.mini_hwnd.store(raw, Ordering::SeqCst);
            self.inner.mini_suspended.store(false, Ordering::SeqCst);
            raw
        } else {
            0
        };
        #[cfg(not(windows))]
        let mini_hwnd_raw: isize = 0;

        #[cfg(windows)]
        configure_mini_webview(&mini_win, self.clone(), app.clone(), suspend.clone());

        #[cfg(windows)]
        self.attach_pill_backdrop(app, &mini_win, pill_width, gen);

        if self.inner.mini_gen.load(Ordering::SeqCst) != gen || !self.is_mini() {
            self.inner.mini_hwnd.store(0, Ordering::SeqCst);
            self.detach_all_mini_backdrops(app);
            let _ = mini_win.destroy();
            return Err(tauri::Error::WindowNotFound);
        }

        // Cloak (`DWMWA_CLOAK = TRUE`) and make click-through BEFORE `SW_SHOWNOACTIVATE` so
        // WebView2 exits hidden-tab throttling and pre-rasterizes `.shell` (fonts, cover art, GPU
        // tiles) at full vsync while remaining 100% invisible and non-interactive on screen!
        #[cfg(windows)]
        if mini_hwnd_raw != 0 {
            Self::run_on_main_sync(app, move || {
                let h = windows::Win32::Foundation::HWND(mini_hwnd_raw as *mut core::ffi::c_void);
                let _ = crate::suspend::set_hwnd_transitions_disabled(h, true);
                let _ = crate::suspend::set_hwnd_cloaked(h, true);
                set_hwnd_click_through(h, true);
                show_mini_hwnd_no_activate(h);
            });
        }

        let ctrl_ev = self.clone();
        let app_ev = app.clone();
        let suspend_ev = suspend.clone();
        let mini_ev = mini_win.clone();
        mini_win.on_window_event(move |event| {
            let is_current_mini = mini_hwnd_raw == 0
                || ctrl_ev.inner.mini_hwnd.load(Ordering::SeqCst) == mini_hwnd_raw;
            match event {
                WindowEvent::Moved(pos) => {
                    if is_current_mini
                        && ctrl_ev.is_mini()
                        && ctrl_ev.inner.mini_uncloaked.load(Ordering::SeqCst)
                        && !ctrl_ev.inner.resizing.load(Ordering::SeqCst)
                    {
                        ctrl_ev.capture_mini_moved_position(pos.x, pos.y);
                        if ctrl_ev.is_queue_open()
                            || ctrl_ev.inner.queue_closing.load(Ordering::SeqCst)
                        {
                            ctrl_ev.sync_queue_position_on_move(&app_ev, &mini_ev, pos.x, pos.y);
                        }
                        ctrl_ev.schedule_persist();
                    }
                }
                WindowEvent::Resized(size) => {
                    if is_current_mini && ctrl_ev.is_mini() {
                        let scale = ctrl_ev.mini_scale();
                        let pill_w_logical = ((size.width as f64) / scale - MINI_PAD_X * 2.0)
                            .clamp(MINI_PILL_WIDTH_MIN, MINI_PILL_WIDTH_MAX);
                        ctrl_ev.sync_both_backdrops(&app_ev, pill_w_logical, scale);
                    }
                }
                WindowEvent::ScaleFactorChanged {
                    scale_factor,
                    new_inner_size,
                    ..
                } => {
                    if is_current_mini && ctrl_ev.is_mini() {
                        let scale = ctrl_ev.set_mini_scale(*scale_factor);
                        ctrl_ev.sync_queue_on_scale_change(
                            &app_ev,
                            &mini_ev,
                            scale,
                            new_inner_size.width as i32,
                        );
                    }
                }
                WindowEvent::CloseRequested { api, .. } => {
                    if !suspend_ev.is_quitting() {
                        api.prevent_close();
                        let latest = app_ev
                            .try_state::<crate::ipc::AppState>()
                            .map(|s| s.player.state());
                        ctrl_ev.exit_mini_mode(&app_ev, &suspend_ev, latest, true);
                    }
                }
                WindowEvent::Destroyed if is_current_mini => {
                    ctrl_ev.inner.mini_hwnd.store(0, Ordering::SeqCst);
                    ctrl_ev.inner.mini_suspended.store(false, Ordering::SeqCst);
                    ctrl_ev.inner.mini_suspend_gen.fetch_add(1, Ordering::SeqCst);
                    ctrl_ev.detach_all_mini_backdrops(&app_ev);
                    if let Some(q_win) = app_ev.get_webview_window(MINI_QUEUE_WINDOW_LABEL) {
                        let _ = q_win.destroy();
                    }
                    ctrl_ev.reset_queue_flags();
                    if ctrl_ev.inner.mini.swap(false, Ordering::SeqCst) {
                        ctrl_ev.reset_mini_transition_flags();
                        ctrl_ev.inner.resizing.store(false, Ordering::SeqCst);
                        let _ = app_ev.emit_to("main", "window:miniMode", false);
                        if !suspend_ev.is_quitting() {
                            let latest = app_ev
                                .try_state::<crate::ipc::AppState>()
                                .map(|s| s.player.state());
                            suspend_ev.show_and_resume(&app_ev, latest);
                        }
                    }
                }
                _ => {}
            }
        });

        Ok(())
    }

    #[cfg(windows)]
    fn run_on_main_sync(app: &AppHandle, f: impl FnOnce() + Send + 'static) {
        let (tx, rx) = std::sync::mpsc::sync_channel::<()>(1);
        if app
            .run_on_main_thread(move || {
                f();
                let _ = tx.send(());
            })
            .is_ok()
        {
            let _ = rx.recv_timeout(Duration::from_secs(2));
        }
    }

    #[cfg(windows)]
    async fn run_on_main_async<T: Send + 'static>(
        app: &AppHandle,
        f: impl FnOnce() -> T + Send + 'static,
    ) -> Option<T> {
        let (tx, rx) = tokio::sync::oneshot::channel::<T>();
        if app
            .run_on_main_thread(move || {
                let _ = tx.send(f());
            })
            .is_err()
        {
            return None;
        }
        tokio::time::timeout(Duration::from_secs(2), rx)
            .await
            .ok()?
            .ok()
    }

    #[cfg(windows)]
    fn attach_pill_backdrop(
        &self,
        app: &AppHandle,
        win: &WebviewWindow,
        pill_width: f64,
        gen: u64,
    ) {
        let Ok(hwnd) = win.hwnd() else {
            return;
        };
        let hwnd_raw = hwnd.0 as isize;
        let scale = self.set_mini_scale(win.scale_factor().unwrap_or(1.0));
        let ctrl = self.clone();
        let win_clone = win.clone();
        Self::run_on_main_sync(app, move || {
            let hwnd = windows::Win32::Foundation::HWND(hwnd_raw as *mut core::ffi::c_void);
            let still_valid = ctrl.inner.mini_gen.load(Ordering::SeqCst) == gen
                && ctrl.is_mini()
                && unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(hwnd)).as_bool() };
            if !still_valid {
                ctrl.inner.backdrop_pending.store(false, Ordering::SeqCst);
                return;
            }
            let active = crate::mini_backdrop::attach_pill_on_ui_thread(hwnd, pill_width, scale);
            ctrl.inner.native_blur.store(active, Ordering::SeqCst);
            ctrl.inner.backdrop_pending.store(false, Ordering::SeqCst);
            *lock_unpoison(&ctrl.inner.pill_backdrop_target) =
                active.then(|| BackdropDims::new(pill_width, scale));
            *lock_unpoison(&ctrl.inner.queue_backdrop_target) = None;
            if active {
                let _ = win_clone.eval("document.documentElement.dataset.nativeBlur = '';");
            }
        });
    }

    #[cfg(windows)]
    fn attach_queue_backdrop(
        &self,
        app: &AppHandle,
        win: &WebviewWindow,
        pill_width: f64,
        scale: f64,
        gen: u64,
    ) {
        if !self.inner.native_blur.load(Ordering::SeqCst) {
            return;
        }
        let Ok(hwnd) = win.hwnd() else {
            return;
        };
        let hwnd_raw = hwnd.0 as isize;
        let ctrl = self.clone();
        let win_clone = win.clone();
        Self::run_on_main_sync(app, move || {
            let hwnd = windows::Win32::Foundation::HWND(hwnd_raw as *mut core::ffi::c_void);
            let still_valid = ctrl.inner.mini_gen.load(Ordering::SeqCst) == gen
                && ctrl.is_mini()
                && ctrl.inner.native_blur.load(Ordering::SeqCst)
                && ctrl.inner.queue_hwnd.load(Ordering::SeqCst) == hwnd_raw
                && unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(hwnd)).as_bool() };
            if !still_valid {
                return;
            }
            if crate::mini_backdrop::attach_queue_on_ui_thread(hwnd, pill_width, scale) {
                *lock_unpoison(&ctrl.inner.queue_backdrop_target) =
                    Some(BackdropDims::new(pill_width, scale));
                let _ = win_clone.eval("document.documentElement.dataset.nativeBlur = '';");
            }
        });
    }

    #[cfg(any(windows, test))]
    fn record_backdrop_sync(slot: &Mutex<Option<BackdropDims>>, next: BackdropDims) -> bool {
        let mut target = lock_unpoison(slot);
        if *target == Some(next) {
            return false;
        }
        *target = Some(next);
        true
    }

    #[cfg(any(windows, test))]
    fn record_pill_backdrop_sync(&self, next: BackdropDims) -> bool {
        Self::record_backdrop_sync(&self.inner.pill_backdrop_target, next)
    }

    #[cfg(any(windows, test))]
    fn record_queue_backdrop_sync(&self, next: BackdropDims) -> bool {
        Self::record_backdrop_sync(&self.inner.queue_backdrop_target, next)
    }

    #[cfg(windows)]
    fn schedule_backdrop_flush(&self, app: &AppHandle) {
        if self.inner.backdrop_pending.swap(true, Ordering::SeqCst) {
            return;
        }
        let ctrl = self.clone();
        if app
            .run_on_main_thread(move || {
                ctrl.inner.backdrop_pending.store(false, Ordering::SeqCst);
                if !ctrl.inner.native_blur.load(Ordering::SeqCst) {
                    return;
                }
                if let Some(p) = *lock_unpoison(&ctrl.inner.pill_backdrop_target) {
                    crate::mini_backdrop::update_pill_on_ui_thread(p.pill_width(), p.scale());
                }
                if let Some(q) = *lock_unpoison(&ctrl.inner.queue_backdrop_target) {
                    crate::mini_backdrop::update_queue_on_ui_thread(q.pill_width(), q.scale());
                }
            })
            .is_err()
        {
            self.inner.backdrop_pending.store(false, Ordering::SeqCst);
        }
    }

    #[cfg(windows)]
    fn sync_queue_backdrop(&self, app: &AppHandle, pill_width: f64, scale: f64) {
        if !self.inner.native_blur.load(Ordering::SeqCst) {
            return;
        }
        let next = BackdropDims::new(pill_width, scale);
        if !self.record_queue_backdrop_sync(next) {
            return;
        }
        if crate::mini_backdrop::try_update_queue_on_current_thread(
            next.pill_width(),
            next.scale(),
        ) {
            return;
        }
        self.schedule_backdrop_flush(app);
    }

    #[cfg(not(windows))]
    fn sync_queue_backdrop(&self, _: &AppHandle, _: f64, _: f64) {}

    #[cfg(windows)]
    fn sync_both_backdrops(&self, app: &AppHandle, pill_width: f64, scale: f64) {
        if !self.inner.native_blur.load(Ordering::SeqCst) {
            return;
        }
        let next = BackdropDims::new(pill_width, scale);
        let pill_dirty = self.record_pill_backdrop_sync(next);
        let queue_dirty = self.record_queue_backdrop_sync(next);
        if !pill_dirty && !queue_dirty {
            return;
        }
        if crate::mini_backdrop::try_update_both_on_current_thread(next.pill_width(), next.scale())
        {
            return;
        }
        self.schedule_backdrop_flush(app);
    }

    #[cfg(not(windows))]
    fn sync_both_backdrops(&self, _: &AppHandle, _: f64, _: f64) {}

    #[cfg(windows)]
    fn animate_pill_backdrop(&self, app: &AppHandle, open: bool, reduced_motion: bool) {
        if !self.inner.native_blur.load(Ordering::SeqCst) {
            return;
        }
        let _ = app.run_on_main_thread(move || {
            crate::mini_backdrop::animate_pill_on_ui_thread(open, reduced_motion);
        });
    }

    #[cfg(not(windows))]
    fn animate_pill_backdrop(&self, _: &AppHandle, _: bool, _: bool) {}

    #[cfg(windows)]
    fn animate_queue_backdrop(
        &self,
        app: &AppHandle,
        open: bool,
        side_up: bool,
        reduced_motion: bool,
    ) {
        if !self.inner.native_blur.load(Ordering::SeqCst) {
            return;
        }
        let _ = app.run_on_main_thread(move || {
            crate::mini_backdrop::animate_queue_on_ui_thread(open, side_up, reduced_motion);
        });
    }

    #[cfg(not(windows))]
    fn animate_queue_backdrop(&self, _: &AppHandle, _: bool, _: bool, _: bool) {}

    /// Runs `animate_queue_on_ui_thread` and awaits its UI-thread commit so `MiniQueueApp.tsx`'s
    /// alpha handoff (`0.94 -> 0.66`) only engages once WinRT blur is genuinely animating.
    #[cfg(windows)]
    async fn animate_queue_backdrop_sync(
        &self,
        app: &AppHandle,
        open: bool,
        side_up: bool,
        reduced_motion: bool,
    ) {
        if !self.inner.native_blur.load(Ordering::SeqCst) {
            return;
        }
        let _ = Self::run_on_main_async(app, move || {
            crate::mini_backdrop::animate_queue_on_ui_thread(open, side_up, reduced_motion);
        })
        .await;
    }

    #[cfg(not(windows))]
    async fn animate_queue_backdrop_sync(&self, _: &AppHandle, _: bool, _: bool, _: bool) {}

    #[cfg(windows)]
    fn hide_queue_backdrop(&self, app: &AppHandle) {
        if !self.inner.native_blur.load(Ordering::SeqCst) {
            return;
        }
        let _ = app.run_on_main_thread(|| {
            crate::mini_backdrop::hide_queue_on_ui_thread();
        });
    }

    #[cfg(not(windows))]
    fn hide_queue_backdrop(&self, _: &AppHandle) {}

    #[cfg(windows)]
    fn detach_queue_backdrop(&self, app: &AppHandle) {
        *lock_unpoison(&self.inner.queue_backdrop_target) = None;
        let _ = app.run_on_main_thread(|| {
            crate::mini_backdrop::detach_queue_on_ui_thread();
        });
    }

    #[cfg(not(windows))]
    fn detach_queue_backdrop(&self, _: &AppHandle) {}

    #[cfg(windows)]
    fn detach_all_mini_backdrops(&self, app: &AppHandle) {
        self.inner.native_blur.store(false, Ordering::SeqCst);
        self.inner.backdrop_pending.store(false, Ordering::SeqCst);
        *lock_unpoison(&self.inner.pill_backdrop_target) = None;
        *lock_unpoison(&self.inner.queue_backdrop_target) = None;
        let _ = app.run_on_main_thread(|| {
            crate::mini_backdrop::detach_all_on_ui_thread();
        });
    }

    #[cfg(not(windows))]
    fn detach_all_mini_backdrops(&self, _: &AppHandle) {}

    /// Stage 1 of mini-player reveal: invoked by `MiniApp.tsx` after cloaked pre-rasterization
    /// (fonts, cover art, 2×rAF at `opacity: 1` behind `DWMWA_CLOAK = TRUE`) and priming (`opacity: 0`
    /// for animated reveal, or `opacity: 1` for reduced motion).
    pub fn notify_mini_ready(
        &self,
        app: &AppHandle,
        suspend: &SuspendController,
        reduced_motion: bool,
    ) -> MiniReadyStatus {
        let status = self.mini_ready_status();
        if !self.is_mini() {
            return status;
        }
        if reduced_motion {
            self.inner.mini_reduced_motion.store(true, Ordering::SeqCst);
        }
        let gen = self.inner.mini_gen.load(Ordering::SeqCst);
        self.inner.mini_prepared.store(true, Ordering::SeqCst);
        if self.inner.mini_uncloaked.load(Ordering::SeqCst) {
            // If `MINI_PREPARE_FALLBACK` already uncloaked before JS finished preparing,
            // re-emit `mini:reveal` so React animates `.shell` and sends `commit: true`.
            if let Some(win) = app.get_webview_window(MINI_WINDOW_LABEL) {
                if self.inner.native_blur.load(Ordering::SeqCst) {
                    let _ = win.eval("document.documentElement.dataset.nativeBlur = '';");
                }
                let effective_reduced = self.inner.mini_reduced_motion.load(Ordering::SeqCst)
                    || crate::suspend::os_prefers_reduced_motion();
                let _ = win.emit(
                    "mini:reveal",
                    MiniRevealEvent {
                        reduced_motion: effective_reduced,
                    },
                );
            }
            return self.mini_ready_status();
        }
        self.try_begin_mini_reveal(app, suspend, gen);
        self.mini_ready_status()
    }

    /// Stage 2 of mini-player reveal: invoked by `MiniApp.tsx` **2×rAF AFTER `data-phase="shown"`**
    /// so `.shell` is already visibly compositing onto DWM before `PillBackdrop` begins its
    /// delayed/ease-in-out opacity bloom — making bare Gaussian blur physically impossible.
    pub fn commit_mini_reveal(
        &self,
        app: &AppHandle,
        _suspend: &SuspendController,
        reduced_motion: bool,
    ) -> MiniReadyStatus {
        let status = self.mini_ready_status();
        if !self.is_mini() {
            return status;
        }
        let gen = self.inner.mini_gen.load(Ordering::SeqCst);
        self.commit_mini_reveal_for_gen(app, gen, reduced_motion);
        self.mini_ready_status()
    }

    /// Barrier that uncloaks `mini-player` ONLY after BOTH `main` has finished fading out
    /// (`mini_main_fade_done`) AND `MiniApp` has pre-rasterized & primed (`mini_prepared`).
    fn try_begin_mini_reveal(&self, app: &AppHandle, _suspend: &SuspendController, gen: u64) {
        if !self.should_begin_mini_reveal(gen) {
            return;
        }
        if self.inner.mini_uncloaked.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(win) = app.get_webview_window(MINI_WINDOW_LABEL) else {
            return;
        };
        let _ = self.set_mini_scale(win.scale_factor().unwrap_or(1.0));
        if self.inner.native_blur.load(Ordering::SeqCst) {
            let _ = win.eval("document.documentElement.dataset.nativeBlur = '';");
        }
        let effective_reduced = self.inner.mini_reduced_motion.load(Ordering::SeqCst)
            || crate::suspend::os_prefers_reduced_motion();
        if effective_reduced {
            // In reduced motion, `.shell` already painted at `opacity: 1` behind `DWMWA_CLOAK = TRUE`.
            // Atomically snap `PillBackdrop` to `opacity: 1` and uncloak in one UI-thread turn.
            self.inner.mini_commit_acked.store(true, Ordering::SeqCst);
        }

        // Uncloak, restore input, and emit `mini:reveal` atomically on the owning UI thread so
        // `DWMWA_CLOAK = FALSE` is committed strictly before `.shell` begins fading `0 -> 1`.
        #[cfg(windows)]
        if let Ok(hwnd) = win.hwnd() {
            let hwnd_raw = hwnd.0 as isize;
            let ctrl_ui = self.clone();
            let win_ui = win.clone();
            let _ = app.run_on_main_thread(move || {
                if ctrl_ui.inner.mini_gen.load(Ordering::SeqCst) != gen || !ctrl_ui.is_mini() {
                    return;
                }
                if effective_reduced && ctrl_ui.inner.native_blur.load(Ordering::SeqCst) {
                    crate::mini_backdrop::animate_pill_on_ui_thread(true, true);
                }
                let h = windows::Win32::Foundation::HWND(hwnd_raw as *mut core::ffi::c_void);
                let _ = crate::suspend::set_hwnd_cloaked(h, false);
                set_hwnd_click_through(h, false);
                crate::suspend::raise_window_topmost(&win_ui, false);
                if effective_reduced {
                    let _ = win_ui.set_focus();
                }
                ctrl_ui.spawn_click_through_tracker(hwnd_raw, gen);
                let _ = win_ui.emit(
                    "mini:reveal",
                    MiniRevealEvent {
                        reduced_motion: effective_reduced,
                    },
                );
            });
            if effective_reduced {
                self.schedule_queue_prewarm(app, gen);
            }
            return;
        }
        #[cfg(not(windows))]
        {
            let _ = win.show();
            if effective_reduced {
                let _ = win.set_focus();
            }
        }
        let _ = win.emit(
            "mini:reveal",
            MiniRevealEvent {
                reduced_motion: effective_reduced,
            },
        );
        if effective_reduced {
            self.schedule_queue_prewarm(app, gen);
        }
    }

    fn commit_mini_reveal_for_gen(&self, app: &AppHandle, gen: u64, reduced_motion: bool) {
        if self.inner.mini_gen.load(Ordering::SeqCst) != gen
            || !self.is_mini()
            || !self.inner.mini_uncloaked.load(Ordering::SeqCst)
        {
            return;
        }
        if self.inner.mini_commit_acked.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(win) = app.get_webview_window(MINI_WINDOW_LABEL) else {
            return;
        };
        let effective_reduced = reduced_motion
            || self.inner.mini_reduced_motion.load(Ordering::SeqCst)
            || crate::suspend::os_prefers_reduced_motion();
        #[cfg(windows)]
        {
            let ctrl_ui = self.clone();
            let win_ui = win.clone();
            let _ = app.run_on_main_thread(move || {
                if ctrl_ui.inner.mini_gen.load(Ordering::SeqCst) != gen || !ctrl_ui.is_mini() {
                    return;
                }
                if ctrl_ui.inner.native_blur.load(Ordering::SeqCst) {
                    crate::mini_backdrop::animate_pill_on_ui_thread(true, effective_reduced);
                }
                crate::suspend::raise_window_topmost(&win_ui, false);
                let _ = win_ui.set_focus();
            });
        }
        #[cfg(not(windows))]
        {
            let _ = effective_reduced;
            let _ = win.set_focus();
        }
        // Lazily pre-warm the separate owned `mini-queue` ~250ms after `mini-player` commits
        // so entering mini mode stays completely contention-free.
        self.schedule_queue_prewarm(app, gen);
    }

    fn cloak_and_destroy_mini_window_handles(&self, app: &AppHandle) {
        self.inner.mini_hwnd.store(0, Ordering::SeqCst);
        self.inner.mini_suspended.store(false, Ordering::SeqCst);
        self.inner.mini_suspend_gen.fetch_add(1, Ordering::SeqCst);
        #[cfg(windows)]
        {
            if let Some(q_win) = app.get_webview_window(MINI_QUEUE_WINDOW_LABEL) {
                if let Ok(hwnd) = q_win.hwnd() {
                    let _ = crate::suspend::set_hwnd_cloaked(hwnd, true);
                }
            }
            if let Some(mini_win) = app.get_webview_window(MINI_WINDOW_LABEL) {
                if let Ok(hwnd) = mini_win.hwnd() {
                    let _ = crate::suspend::set_hwnd_cloaked(hwnd, true);
                }
            }
        }
        self.detach_all_mini_backdrops(app);
        if let Some(q_win) = app.get_webview_window(MINI_QUEUE_WINDOW_LABEL) {
            let _ = q_win.destroy();
        }
        if let Some(mini_win) = app.get_webview_window(MINI_WINDOW_LABEL) {
            let _ = mini_win.destroy();
        }
    }

    /// Parks `mini-player` and `mini-queue` hidden (`SW_HIDE`, cloaked, click-through, GPU blur
    /// visuals at opacity 0) while preserving both WebView2 controllers and the shared Win11
    /// `Compositor` for instant zero-stutter re-entry, then schedules idle `TrySuspend()` (~2-5 MB).
    async fn park_mini_windows_hidden(&self, app: &AppHandle, exit_gen: u64) {
        #[cfg(windows)]
        {
            let ctrl_ui = self.clone();
            let app_ui = app.clone();
            let _ = Self::run_on_main_async(app, move || {
                if ctrl_ui.inner.mini_gen.load(Ordering::SeqCst) != exit_gen || ctrl_ui.is_mini() {
                    return;
                }
                if ctrl_ui.inner.native_blur.load(Ordering::SeqCst) {
                    crate::mini_backdrop::hide_queue_on_ui_thread();
                    crate::mini_backdrop::hide_pill_on_ui_thread();
                }
                if let Some(q_win) = app_ui.get_webview_window(MINI_QUEUE_WINDOW_LABEL) {
                    if let Ok(q_hwnd) = q_win.hwnd() {
                        set_hwnd_click_through(q_hwnd, true);
                        hide_queue_hwnd(q_hwnd);
                        let _ = crate::suspend::set_hwnd_cloaked(q_hwnd, false);
                    }
                }
                if let Some(mini_win) = app_ui.get_webview_window(MINI_WINDOW_LABEL) {
                    if let Ok(m_hwnd) = mini_win.hwnd() {
                        let _ = crate::suspend::set_hwnd_cloaked(m_hwnd, true);
                        set_hwnd_click_through(m_hwnd, true);
                        hide_queue_hwnd(m_hwnd);
                    }
                }
            })
            .await;
        }
        #[cfg(not(windows))]
        {
            if let Some(q_win) = app.get_webview_window(MINI_QUEUE_WINDOW_LABEL) {
                let _ = q_win.hide();
            }
            if let Some(mini_win) = app.get_webview_window(MINI_WINDOW_LABEL) {
                let _ = mini_win.hide();
            }
        }

        if self.inner.mini_gen.load(Ordering::SeqCst) != exit_gen || self.is_mini() {
            return;
        }
        if let Some(mini_win) = app.get_webview_window(MINI_WINDOW_LABEL) {
            self.mark_mini_inactive(&mini_win);
            self.schedule_mini_suspend(app, exit_gen, MINI_PARK_SUSPEND_DELAY);
        }
        if let Some(q_win) = app.get_webview_window(MINI_QUEUE_WINDOW_LABEL) {
            if self.inner.queue_ready.load(Ordering::SeqCst) {
                self.mark_queue_inactive(&q_win);
                self.schedule_queue_suspend(app, exit_gen, QUEUE_CLOSE_SUSPEND_DELAY);
            }
        }
    }

    fn teardown_mini_windows(&self, app: &AppHandle) -> bool {
        let was_mini = self.inner.mini.swap(false, Ordering::SeqCst);
        self.reset_mini_transition_flags();
        self.inner.resizing.store(false, Ordering::SeqCst);
        self.inner.mini_gen.fetch_add(1, Ordering::SeqCst);
        self.reset_queue_flags();

        if let Some(mini_win) = app.get_webview_window(MINI_WINDOW_LABEL) {
            self.capture_mini_position_and_width(&mini_win);
            self.persist_now();
        }
        self.cloak_and_destroy_mini_window_handles(app);
        was_mini
    }

    /// Smooth sequential exit from mini mode back to `main`:
    /// 1. Immediately makes `mini-player` (& `mini-queue`) click-through and fades `mini-player`
    ///    OUT (`PillBackdrop` 140ms + `.shell` 180ms so bare blur NEVER lingers on exit!) while
    ///    pre-resuming `main` WebView2 and delivering the latest playback state in parallel.
    /// 2. Cloaks and destroys `mini-player` & `mini-queue` cleanly once faded out (0 MB idle RAM).
    /// 3. Shows `main` at `LWA_ALPHA = 0` (preserving `WS_MAXIMIZE`), settles 2 vsync frames so
    ///    WebView2 commits a fresh live surface, smoothly fades `main` IN (`0 -> 255`, 200ms),
    ///    and cleanly strips `WS_EX_LAYERED` + restores DWM transitions.
    pub async fn exit_mini_mode_smooth(
        &self,
        app: &AppHandle,
        suspend: &SuspendController,
        latest_state: Option<crate::models::PlayerState>,
        reduced_motion: bool,
    ) {
        let effective_reduced = reduced_motion || crate::suspend::os_prefers_reduced_motion();
        let was_mini = self.inner.mini.swap(false, Ordering::SeqCst);
        if !was_mini {
            if !suspend.is_quitting() {
                let was_suspended = suspend.prepare_resume_main_sync(app).await;
                suspend.finish_show_main(app, latest_state, was_suspended);
            }
            return;
        }
        let was_uncloaked = self.inner.mini_uncloaked.swap(false, Ordering::SeqCst);
        self.reset_mini_transition_flags();
        self.inner.resizing.store(false, Ordering::SeqCst);
        let queue_was_open = self.is_queue_open();
        let queue_side = self.queue_side();
        let exit_gen = self.inner.mini_gen.fetch_add(1, Ordering::SeqCst) + 1;
        self.reset_queue_session_flags();

        if let Some(mini_win) = app.get_webview_window(MINI_WINDOW_LABEL) {
            self.capture_mini_position_and_width(&mini_win);
            self.persist_now();
            #[cfg(windows)]
            if let Ok(hwnd) = mini_win.hwnd() {
                set_hwnd_click_through(hwnd, true);
            }
        }
        #[cfg(windows)]
        if let Some(q_win) = app.get_webview_window(MINI_QUEUE_WINDOW_LABEL) {
            if let Ok(hwnd) = q_win.hwnd() {
                set_hwnd_click_through(hwnd, true);
            }
        }

        if suspend.is_quitting() {
            self.reset_queue_flags();
            let _ = app.emit_to("main", "window:miniMode", false);
            self.cloak_and_destroy_mini_window_handles(app);
            return;
        }

        let animate_mini_exit = was_uncloaked && !effective_reduced;
        let was_suspended = if animate_mini_exit {
            // Start mini-player (and open queue) fade-out immediately while resuming `main` in parallel.
            self.animate_pill_backdrop(app, false, false);
            let _ = app.emit_to(MINI_WINDOW_LABEL, "mini:exit", false);
            if queue_was_open {
                self.animate_queue_backdrop(app, false, queue_side == QueueSide::Up, false);
                self.emit_queue_state(app, false, queue_side, false);
            }

            let latest_for_warm = latest_state.clone();
            let (ws, ()) = tokio::join!(
                async {
                    let ws = suspend.prepare_resume_main_sync(app).await;
                    if self.inner.mini_gen.load(Ordering::SeqCst) == exit_gen
                        && !self.is_mini()
                        && !suspend.is_quitting()
                    {
                        let _ = app.emit_to("main", "window:miniMode", false);
                        if let Some(ref st) = latest_for_warm {
                            let _ = app.emit_to("main", "player:changed", st);
                        }
                    }
                    ws
                },
                tokio::time::sleep(Duration::from_millis(MINI_FADE_OUT_MS))
            );
            if self.inner.mini_gen.load(Ordering::SeqCst) != exit_gen
                || self.is_mini()
                || suspend.is_quitting()
            {
                return;
            }
            self.park_mini_windows_hidden(app, exit_gen).await;
            ws
        } else {
            if queue_was_open {
                self.emit_queue_state(app, false, queue_side, true);
            }
            self.park_mini_windows_hidden(app, exit_gen).await;
            let ws = suspend.prepare_resume_main_sync(app).await;
            if self.inner.mini_gen.load(Ordering::SeqCst) != exit_gen
                || self.is_mini()
                || suspend.is_quitting()
            {
                return;
            }
            let _ = app.emit_to("main", "window:miniMode", false);
            ws
        };

        self.fade_in_main_after_resume(
            app,
            suspend,
            exit_gen,
            latest_state,
            was_suspended,
            effective_reduced,
        )
        .await;
    }

    pub fn exit_mini_mode(
        &self,
        app: &AppHandle,
        suspend: &SuspendController,
        latest_state: Option<crate::models::PlayerState>,
        restore_main: bool,
    ) {
        if restore_main && !suspend.is_quitting() {
            let ctrl = self.clone();
            let app_clone = app.clone();
            let suspend_clone = suspend.clone();
            tauri::async_runtime::spawn(async move {
                ctrl.exit_mini_mode_smooth(&app_clone, &suspend_clone, latest_state, false)
                    .await;
            });
            return;
        }
        let was_mini = self.teardown_mini_windows(app);
        if was_mini {
            let _ = app.emit_to("main", "window:miniMode", false);
        }
    }

    fn exit_mini_mode_immediate(
        &self,
        app: &AppHandle,
        suspend: &SuspendController,
        latest_state: Option<crate::models::PlayerState>,
    ) {
        let was_mini = self.teardown_mini_windows(app);
        if was_mini {
            let _ = app.emit_to("main", "window:miniMode", false);
        }
        if !suspend.is_quitting() {
            suspend.show_and_resume(app, latest_state);
        }
    }

    pub fn exit_mini_if_active(
        &self,
        app: &AppHandle,
        suspend: &SuspendController,
        latest_state: Option<crate::models::PlayerState>,
    ) -> bool {
        if !self.is_mini() {
            return false;
        }
        self.exit_mini_mode(app, suspend, latest_state, true);
        true
    }

    pub fn destroy_mini_only(&self, app: &AppHandle) {
        let _ = self.teardown_mini_windows(app);
    }

    /// Single unified click-through tracker managing BOTH `mini-player` and `mini-queue` HWNDs
    /// on one async loop (zero extra threads):
    /// - `mini-player`: 3-tick (~48ms) leave grace; disables seek corridor when `queue_open && Up`.
    /// - `mini-queue`: **0 leave_ticks (instant)** so its bottom 24px transparent margin NEVER blocks
    ///   clicks on the top 16px of `mini-player`'s pill when opened above!
    #[cfg(windows)]
    fn spawn_click_through_tracker(&self, hwnd_raw: isize, gen: u64) {
        use windows::Win32::Foundation::{HWND, POINT, RECT};
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
        use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetWindowRect, IsWindow};

        let ctrl = self.clone();
        tauri::async_runtime::spawn(async move {
            let mut pill_engaged = false;
            let mut pill_ignoring = false;
            let mut pill_leave_ticks: u8 = 0;

            let mut q_engaged = false;
            let mut q_ignoring = true;
            let mut q_synced_hwnd: isize = 0;

            let mut still_ticks: u8 = 0;
            let mut last_near = false;
            let mut last_mid = false;
            let mut prev_cursor: Option<(i32, i32)> = None;
            let mut prev_rect: Option<(i32, i32, i32, i32)> = None;
            let mut prev_q_rect: Option<(i32, i32, i32, i32)> = None;
            let mut prev_q_hwnd: isize = 0;
            let mut prev_queue_open = false;
            let mut prev_queue_above = false;
            let mut prev_scale_bits: u64 = 0;

            loop {
                if ctrl.inner.mini_gen.load(Ordering::SeqCst) != gen || !ctrl.is_mini() {
                    break;
                }

                let q_hwnd_raw = ctrl.inner.queue_hwnd.load(Ordering::SeqCst);
                let queue_open = ctrl.inner.queue_open.load(Ordering::SeqCst);

                if ctrl.inner.resizing.load(Ordering::SeqCst) {
                    if pill_ignoring {
                        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
                        set_hwnd_click_through(hwnd, false);
                        pill_ignoring = false;
                    }
                    if queue_open && q_hwnd_raw != 0 && (q_ignoring || q_synced_hwnd != q_hwnd_raw)
                    {
                        let q_hwnd = HWND(q_hwnd_raw as *mut core::ffi::c_void);
                        if unsafe { IsWindow(Some(q_hwnd)).as_bool() } {
                            set_hwnd_click_through(q_hwnd, false);
                            q_ignoring = false;
                            q_synced_hwnd = q_hwnd_raw;
                        }
                    }
                    pill_engaged = true;
                    pill_leave_ticks = 0;
                    still_ticks = 0;
                    prev_cursor = None;
                    tokio::time::sleep(Duration::from_millis(16)).await;
                    continue;
                }

                let sampled = unsafe {
                    let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
                    let mut pt = POINT::default();
                    let mut rect = RECT::default();
                    if GetWindowRect(hwnd, &mut rect).is_err() {
                        if !IsWindow(Some(hwnd)).as_bool() {
                            break;
                        }
                        None
                    } else if GetCursorPos(&mut pt).is_err() {
                        None
                    } else {
                        let q_rect = if q_hwnd_raw != 0 {
                            let q_hwnd = HWND(q_hwnd_raw as *mut core::ffi::c_void);
                            let mut qrc = RECT::default();
                            if GetWindowRect(q_hwnd, &mut qrc).is_ok() {
                                Some(qrc)
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        Some((pt, rect, q_rect))
                    }
                };
                let Some((cursor, rc, q_rc)) = sampled else {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                };

                let queue_above = queue_open && ctrl.queue_side() == QueueSide::Up;
                let scale_bits = ctrl.inner.mini_scale_bits.load(Ordering::Relaxed);
                let cursor_tuple = (cursor.x, cursor.y);
                let rect_tuple = (rc.left, rc.top, rc.right, rc.bottom);
                let q_rect_tuple = q_rc.map(|r| (r.left, r.top, r.right, r.bottom));

                let all_ignoring = pill_ignoring && (q_hwnd_raw == 0 || q_ignoring);
                let any_engaged = pill_engaged || q_engaged;

                // Stationary idle fast-path: skip floating-point hit-testing and GetAsyncKeyState
                // while both windows are click-through and nothing moved or changed state.
                if all_ignoring
                    && !any_engaged
                    && pill_leave_ticks == 0
                    && (q_hwnd_raw == 0 || q_synced_hwnd == q_hwnd_raw)
                    && prev_cursor == Some(cursor_tuple)
                    && prev_rect == Some(rect_tuple)
                    && prev_q_rect == q_rect_tuple
                    && prev_q_hwnd == q_hwnd_raw
                    && prev_queue_open == queue_open
                    && prev_queue_above == queue_above
                    && prev_scale_bits == scale_bits
                {
                    still_ticks = still_ticks.saturating_add(1);
                    let sleep_ms = click_through_poll_interval_ms(
                        false,
                        0,
                        last_near,
                        last_mid,
                        still_ticks,
                        true,
                    );
                    tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
                    continue;
                }

                still_ticks = 0;
                prev_cursor = Some(cursor_tuple);
                prev_rect = Some(rect_tuple);
                prev_q_rect = q_rect_tuple;
                prev_q_hwnd = q_hwnd_raw;
                prev_queue_open = queue_open;
                prev_queue_above = queue_above;
                prev_scale_bits = scale_bits;

                let scale = crate::suspend::sanitize_scale(f64::from_bits(scale_bits));
                let win_w = ((rc.right - rc.left) as f64) / scale;
                let win_h = ((rc.bottom - rc.top) as f64) / scale;
                let lx = (cursor.x - rc.left) as f64 / scale;
                let ly = (cursor.y - rc.top) as f64 / scale;

                let (mut near_window, mut mid_window) = halo_membership(lx, ly, win_w, win_h);

                let q_local = if let Some(qrc) = q_rc {
                    let qw = ((qrc.right - qrc.left) as f64) / scale;
                    let qh = ((qrc.bottom - qrc.top) as f64) / scale;
                    let qlx = (cursor.x - qrc.left) as f64 / scale;
                    let qly = (cursor.y - qrc.top) as f64 / scale;
                    if queue_open {
                        let (q_near, q_mid) = halo_membership(qlx, qly, qw, qh);
                        near_window |= q_near;
                        mid_window |= q_mid;
                    }
                    Some((qlx, qly, qw))
                } else {
                    None
                };

                last_near = near_window;
                last_mid = mid_window;

                // Only query mouse button state while engaged (needed to hold drag/scrub outside either window).
                let lbutton_down = if pill_engaged || q_engaged {
                    unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0 }
                } else {
                    false
                };

                // 1. Evaluate `mini-player` (keeps 3-tick leave grace for smooth hover seek travel).
                let pill_want_ignore = if pill_engaged && lbutton_down {
                    pill_leave_ticks = 0;
                    false
                } else if point_in_pill_interactive_zone(lx, ly, win_w, pill_engaged, queue_above) {
                    pill_engaged = true;
                    pill_leave_ticks = 0;
                    false
                } else {
                    pill_engaged = false;
                    if !pill_ignoring {
                        pill_leave_ticks = pill_leave_ticks.saturating_add(1);
                        pill_leave_ticks >= 3
                    } else {
                        true
                    }
                };

                if pill_want_ignore != pill_ignoring {
                    let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
                    set_hwnd_click_through(hwnd, pill_want_ignore);
                    pill_ignoring = pill_want_ignore;
                }

                // 2. Evaluate `mini-queue` with **0 leave_ticks (instant)** so its bottom 24px transparent
                //    margin NEVER intercepts clicks destined for the top of `mini-player`'s pill!
                if q_hwnd_raw != 0 {
                    let q_want_ignore = if !queue_open {
                        q_engaged = false;
                        true
                    } else if let Some((qlx, qly, qw)) = q_local {
                        if q_engaged && lbutton_down {
                            false
                        } else if point_in_queue_card(qlx, qly, qw) {
                            q_engaged = true;
                            false
                        } else {
                            q_engaged = false;
                            true
                        }
                    } else {
                        q_engaged = false;
                        true
                    };

                    if q_want_ignore != q_ignoring || q_synced_hwnd != q_hwnd_raw {
                        let q_hwnd = HWND(q_hwnd_raw as *mut core::ffi::c_void);
                        if unsafe { IsWindow(Some(q_hwnd)).as_bool() } {
                            set_hwnd_click_through(q_hwnd, q_want_ignore);
                            q_ignoring = q_want_ignore;
                            q_synced_hwnd = q_hwnd_raw;
                        }
                    }
                } else {
                    q_engaged = false;
                    q_ignoring = true;
                    q_synced_hwnd = 0;
                }

                let sleep_ms = click_through_poll_interval_ms(
                    pill_engaged || q_engaged,
                    pill_leave_ticks,
                    near_window,
                    mid_window,
                    still_ticks,
                    pill_ignoring && (q_hwnd_raw == 0 || q_ignoring),
                );
                tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
            }
        });
    }
}

fn transparent_mini_window_builder<'a>(
    app: &'a AppHandle,
    label: &str,
    html_file: &str,
    allowed_path: &'static str,
    width: f64,
    height: f64,
    skip_taskbar: bool,
) -> WebviewWindowBuilder<'a, tauri::Wry, AppHandle> {
    let builder = WebviewWindowBuilder::new(app, label, WebviewUrl::App(html_file.into()))
        .title("MeloDesk")
        .inner_size(width, height)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .resizable(false)
        .minimizable(false)
        .maximizable(false)
        .skip_taskbar(skip_taskbar)
        .always_on_top(true)
        .visible(false)
        .disable_drag_drop_handler()
        .devtools(cfg!(debug_assertions))
        .on_navigation(move |url| crate::is_allowed_app_page_url(url, allowed_path));

    #[cfg(windows)]
    {
        // WS_EX_NOREDIRECTIONBITMAP is required by Windows.UI.Composition HostBackdropBrush
        // so DWM composites the rounded Gaussian blur visuals underneath WebView2 cleanly.
        let args = crate::shared_webview_browser_args();
        builder
            .additional_browser_args(&args)
            .no_redirection_bitmap(true)
    }
    #[cfg(not(windows))]
    {
        builder
    }
}

#[cfg(windows)]
#[inline]
fn halo_membership(x: f64, y: f64, w: f64, h: f64) -> (bool, bool) {
    let near = (-MINI_NEAR_HALO_PX..=w + MINI_NEAR_HALO_PX).contains(&x)
        && (-MINI_NEAR_HALO_PX..=h + MINI_NEAR_HALO_PX).contains(&y);
    let mid = near
        || ((-MINI_MID_HALO_PX..=w + MINI_MID_HALO_PX).contains(&x)
            && (-MINI_MID_HALO_PX..=h + MINI_MID_HALO_PX).contains(&y));
    (near, mid)
}

#[cfg(windows)]
fn work_area_y_for_mini_rect(x: i32, y: i32, w: i32, scale: f64) -> Option<(i32, i32)> {
    let s = crate::suspend::sanitize_scale(scale);
    let pill_cx = x.saturating_add(w / 2);
    let pill_cy = y.saturating_add(((MINI_PAD_TOP + MINI_PILL_HEIGHT * 0.5) * s).round() as i32);
    crate::suspend::monitor_work_area_for_point(pill_cx, pill_cy).map(|(_, top, _, bottom)| (top, bottom))
}

#[cfg(windows)]
fn get_hwnd_rect(hwnd: windows::Win32::Foundation::HWND) -> Option<(i32, i32, i32, i32)> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

    unsafe {
        let mut rc = RECT::default();
        GetWindowRect(hwnd, &mut rc)
            .ok()
            .map(|()| (rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top))
    }
}

#[cfg(windows)]
fn set_hwnd_bounds(
    hwnd: windows::Win32::Foundation::HWND,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) {
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER};

    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            x,
            y,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

#[cfg(windows)]
fn defer_resize_mini_pair(
    mini_hwnd: windows::Win32::Foundation::HWND,
    mini_rect: (i32, i32, i32, i32),
    queue_target: Option<(windows::Win32::Foundation::HWND, i32, i32, i32, i32)>,
) {
    use windows::Win32::UI::WindowsAndMessaging::{
        BeginDeferWindowPos, DeferWindowPos, EndDeferWindowPos, SWP_NOACTIVATE, SWP_NOZORDER,
    };

    let count = if queue_target.is_some() { 2 } else { 1 };
    let flags = SWP_NOZORDER | SWP_NOACTIVATE;
    unsafe {
        if let Ok(hdwp) = BeginDeferWindowPos(count) {
            if let Ok(hdwp) = DeferWindowPos(
                hdwp,
                mini_hwnd,
                None,
                mini_rect.0,
                mini_rect.1,
                mini_rect.2,
                mini_rect.3,
                flags,
            ) {
                let hdwp = if let Some((qh, qx, qy, qw, qh_px)) = queue_target {
                    DeferWindowPos(hdwp, qh, None, qx, qy, qw, qh_px, flags).ok()
                } else {
                    Some(hdwp)
                };
                if let Some(hdwp) = hdwp {
                    let _ = EndDeferWindowPos(hdwp);
                    return;
                }
            }
        }
    }
    set_hwnd_bounds(
        mini_hwnd,
        mini_rect.0,
        mini_rect.1,
        mini_rect.2,
        mini_rect.3,
    );
    if let Some((qh, qx, qy, qw, qh_px)) = queue_target {
        set_hwnd_bounds(qh, qx, qy, qw, qh_px);
    }
}

#[cfg(windows)]
fn run_layered_alpha_ramp(
    hwnd_raw: isize,
    from: u8,
    to: u8,
    duration_ms: u64,
    warm_flushes: u8,
    keep_going: impl Fn() -> bool,
) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::DwmFlush;
    use windows::Win32::UI::WindowsAndMessaging::IsWindow;

    let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
    let flush_frame = || {
        if unsafe { DwmFlush() }.is_err() {
            std::thread::sleep(Duration::from_millis(8));
        }
    };

    for _ in 0..warm_flushes {
        if !keep_going() || !unsafe { IsWindow(Some(hwnd)).as_bool() } {
            return false;
        }
        flush_frame();
    }

    if duration_ms == 0 || from == to {
        if !keep_going() || !unsafe { IsWindow(Some(hwnd)).as_bool() } {
            return false;
        }
        let _ = crate::suspend::set_hwnd_layered_alpha(hwnd, to);
        flush_frame();
        return true;
    }

    // Phase-lock `t = 0` to a fresh DWM vblank tick so the first fade step never suffers
    // random mid-vblank timing jitter.
    if warm_flushes == 0 {
        if !keep_going() || !unsafe { IsWindow(Some(hwnd)).as_bool() } {
            return false;
        }
        flush_frame();
    }

    let start = std::time::Instant::now();
    let total_secs = (duration_ms as f64) / 1000.0;
    let mut last_alpha = from;

    loop {
        if !keep_going() || !unsafe { IsWindow(Some(hwnd)).as_bool() } {
            return false;
        }
        let t = (start.elapsed().as_secs_f64() / total_secs).clamp(0.0, 1.0);
        let next_alpha = interpolate_fade_alpha(from, to, t);
        if next_alpha != last_alpha {
            let _ = crate::suspend::set_hwnd_layered_alpha(hwnd, next_alpha);
            last_alpha = next_alpha;
        }
        if t >= 1.0 {
            if last_alpha != to {
                let _ = crate::suspend::set_hwnd_layered_alpha(hwnd, to);
            }
            flush_frame();
            return true;
        }
        flush_frame();
    }
}

#[cfg(windows)]
fn show_mini_hwnd_no_activate(hwnd: windows::Win32::Foundation::HWND) {
    use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_SHOWNOACTIVATE};

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

#[cfg(windows)]
fn show_queue_hwnd_no_activate(
    hwnd: windows::Win32::Foundation::HWND,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) {
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, ShowWindow, HWND_TOPMOST, SWP_NOACTIVATE, SW_SHOWNOACTIVATE,
    };

    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE,
        );
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

#[cfg(windows)]
fn hide_queue_hwnd(hwnd: windows::Win32::Foundation::HWND) {
    use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};

    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

#[cfg(windows)]
fn set_hwnd_click_through(hwnd: windows::Win32::Foundation::HWND, ignore: bool) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongW, SetWindowLongW, GWL_EXSTYLE, WS_EX_LAYERED, WS_EX_TRANSPARENT,
    };

    // Matches tao's IGNORE_CURSOR_EVENT bitmask (WS_EX_LAYERED | WS_EX_TRANSPARENT) without
    // calling ShowWindow(SW_SHOW) (which would steal focus from the user's active app) and
    // without SetLayeredWindowAttributes (which conflicts with DWM host backdrop alpha).
    unsafe {
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        let mask = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
        let next = if ignore { ex | mask } else { ex & !mask };
        if next != ex {
            SetWindowLongW(hwnd, GWL_EXSTYLE, next as i32);
        }
    }
}

#[cfg(windows)]
fn configure_mini_webview(
    win: &WebviewWindow,
    ctrl: WindowModeController,
    app: AppHandle,
    suspend: SuspendController,
) {
    crate::suspend::configure_transparent_app_webview(win, "/mini.html", move || {
        let latest = app
            .try_state::<crate::ipc::AppState>()
            .map(|s| s.player.state());
        ctrl.exit_mini_mode_immediate(&app, &suspend, latest);
    });
}

#[cfg(windows)]
fn configure_mini_queue_webview(
    win: &WebviewWindow,
    ctrl: WindowModeController,
    app: AppHandle,
    q_hwnd_raw: isize,
) {
    crate::suspend::configure_transparent_app_webview(win, "/mini-queue.html", move || {
        ctrl.on_queue_process_failed(&app, q_hwnd_raw);
    });
}

#[cfg(test)]
pub(crate) mod prop_bridge {
    use super::*;

    pub(crate) fn point_in_rounded_rect(
        x: f64,
        y: f64,
        left: f64,
        top: f64,
        right: f64,
        bottom: f64,
        radius: f64,
    ) -> bool {
        super::point_in_rounded_rect(x, y, left, top, right, bottom, radius)
    }

    pub(crate) fn point_in_pill_interactive_zone(
        x: f64,
        y: f64,
        win_w: f64,
        queue_open: bool,
        queue_side_up: bool,
    ) -> bool {
        super::point_in_pill_interactive_zone(x, y, win_w, queue_open, queue_side_up)
    }

    pub(crate) fn point_in_queue_card(x: f64, y: f64, win_w: f64) -> bool {
        super::point_in_queue_card(x, y, win_w)
    }

    pub(crate) fn test_moved_preserves_width(
        init_w: u32,
        new_x: i32,
        new_y: i32,
    ) -> Option<(Option<i32>, Option<i32>, Option<u32>)> {
        let ctrl = WindowModeController::new(
            Some(SavedWindowState {
                x: 100,
                y: 100,
                width: 1280,
                height: 800,
                maximized: false,
                mini_x: Some(200),
                mini_y: Some(200),
                mini_width: Some(init_w),
            }),
            None,
        );
        ctrl.capture_mini_moved_position(new_x, new_y);
        ctrl.snapshot().map(|s| (s.mini_x, s.mini_y, s.mini_width))
    }

    /// BE-13 + BE-11: Tests `WindowModeController` queue suspend generation guard and RAII `building`/`resizing` flags.
    pub(crate) fn test_queue_suspend_gen_and_raii(ops: &[u8]) -> Result<(), String> {
        let ctrl = WindowModeController::new(None, None);
        ctrl.inner.mini.store(true, Ordering::SeqCst);
        ctrl.inner.queue_ready.store(true, Ordering::SeqCst);
        let mut mini_gen = ctrl.inner.mini_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let mut sgen = ctrl.inner.queue_suspend_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let mut scheduled_for: Option<(u64, u64)> = Some((mini_gen, sgen));
        let mut queue_open = false;

        for &op in ops {
            match op % 5 {
                0 => {
                    // Schedule a fresh suspend token while queue is closed
                    queue_open = false;
                    ctrl.inner.queue_open.store(false, Ordering::SeqCst);
                    sgen = ctrl.inner.queue_suspend_gen.fetch_add(1, Ordering::SeqCst) + 1;
                    scheduled_for = Some((mini_gen, sgen));
                    if !ctrl.can_suspend_queue(mini_gen, sgen) {
                        return Err("fresh queue suspend gen rejected while closed".into());
                    }
                }
                1 => {
                    // Concurrent set_queue_open(true) bumps queue_suspend_gen BEFORE setting queue_open!
                    sgen = ctrl.inner.queue_suspend_gen.fetch_add(1, Ordering::SeqCst) + 1;
                    if let Some((sg_m, sg_s)) = scheduled_for {
                        if sg_s != sgen && ctrl.can_suspend_queue(sg_m, sg_s) {
                            return Err("BE-13: stale queue suspend gen allowed after wakeup bump!".into());
                        }
                    }
                }
                2 => {
                    queue_open = true;
                    ctrl.inner.queue_open.store(true, Ordering::SeqCst);
                    if let Some((sg_m, sg_s)) = scheduled_for {
                        if ctrl.can_suspend_queue(sg_m, sg_s) {
                            return Err("BE-13: queue suspend allowed while queue_open == true".into());
                        }
                    }
                }
                3 => {
                    // Mini generation changes -> previous suspend token invalidated
                    mini_gen = ctrl.inner.mini_gen.fetch_add(1, Ordering::SeqCst) + 1;
                    if let Some((sg_m, sg_s)) = scheduled_for {
                        if sg_m != mini_gen && ctrl.can_suspend_queue(sg_m, sg_s) {
                            return Err("BE-13: stale mini_gen allowed queue suspend".into());
                        }
                    }
                }
                _ => {
                    // BE-11: RAII guard on building & resizing always resets on normal drop
                    let _ = queue_open;
                    if ctrl.inner.building.swap(true, Ordering::SeqCst) {
                        return Err("BE-11: building flag already locked".into());
                    }
                    {
                        let _g = AtomicFlagGuard(Arc::clone(&ctrl.inner.building));
                    }
                    if ctrl.inner.building.load(Ordering::SeqCst) {
                        return Err("BE-11: building flag wedged after drop".into());
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) fn test_atomic_flag_guard_unwind_safety() -> Result<(), String> {
        let flag = Arc::new(AtomicBool::new(false));
        let f = Arc::clone(&flag);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            assert!(!f.swap(true, Ordering::SeqCst));
            let _g = AtomicFlagGuard(f);
            panic!("BE-11 unwind check");
        }));
        if flag.load(Ordering::SeqCst) {
            return Err("BE-11: AtomicFlagGuard failed to release flag on panic unwind".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_window_state_remains_backwards_compatible_with_legacy_json() {
        let legacy = r#"{"x":100,"y":120,"width":1280,"height":860,"maximized":false}"#;
        let parsed: SavedWindowState = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.x, 100);
        assert_eq!(parsed.width, 1280);
        assert_eq!(parsed.mini_x, None);
        assert_eq!(parsed.mini_y, None);
        assert_eq!(parsed.mini_width, None);

        let with_mini = SavedWindowState {
            mini_x: Some(1352),
            mini_y: Some(880),
            mini_width: Some(600),
            ..parsed
        };
        let encoded = serde_json::to_string(&with_mini).unwrap();
        assert!(encoded.contains("\"miniX\":1352"));
        assert!(encoded.contains("\"miniY\":880"));
        assert!(encoded.contains("\"miniWidth\":600"));
        let roundtrip: SavedWindowState = serde_json::from_str(&encoded).unwrap();
        assert_eq!(roundtrip, with_mini);
    }

    #[test]
    fn mini_and_queue_window_constants_and_wire_types_match_contract() {
        assert_eq!(MINI_WINDOW_LABEL, "mini-player");
        assert_eq!(MINI_QUEUE_WINDOW_LABEL, "mini-queue");
        assert_eq!(MINI_PAD_X, 24.0);
        assert_eq!(MINI_PAD_TOP, 64.0);
        assert_eq!(MINI_PAD_BOTTOM, 28.0);
        assert_eq!(MINI_PILL_HEIGHT, 64.0);
        assert_eq!(MINI_WINDOW_HEIGHT, 156.0);

        assert_eq!(MINI_QUEUE_PAD_X, 24.0);
        assert_eq!(MINI_QUEUE_PAD_TOP, 24.0);
        assert_eq!(MINI_QUEUE_PAD_BOTTOM, 24.0);
        assert_eq!(MINI_QUEUE_PANEL_HEIGHT, 304.0);
        assert_eq!(MINI_QUEUE_WINDOW_HEIGHT, 352.0);
        assert_eq!(MINI_QUEUE_GAP, 8.0);
        assert_eq!(MINI_QUEUE_CORNER_RADIUS, 28.0);

        assert_eq!(
            serde_json::to_string(&MiniQueueState {
                open: true,
                side: QueueSide::Up,
            })
            .unwrap(),
            r#"{"open":true,"side":"up"}"#
        );
        assert_eq!(
            serde_json::to_string(&MiniQueueEvent {
                open: false,
                side: QueueSide::Down,
                reduced_motion: true,
            })
            .unwrap(),
            r#"{"open":false,"side":"down","reducedMotion":true}"#
        );
    }

    #[test]
    fn default_mini_position_anchors_visible_pill_top_right() {
        let (x, y) = compute_default_mini_position(0, 0, 1920, MINI_PILL_WIDTH_DEFAULT, 1.0);
        assert_eq!(
            x + MINI_PAD_X as i32 + MINI_PILL_WIDTH_DEFAULT as i32,
            1920 - 24
        );
        assert_eq!(y, 0);
        assert_eq!(y + MINI_PAD_TOP as i32, 64);
        assert!(1032 - (y + MINI_PAD_TOP as i32 + MINI_PILL_HEIGHT as i32) > 800);

        let (sx, sy) = compute_default_mini_position(-1920, 48, 1920, 600.0, 1.25);
        let pad_x = (MINI_PAD_X * 1.25).round() as i32;
        let pad_top = (MINI_PAD_TOP * 1.25).round() as i32;
        let pill_w = (600.0_f64 * 1.25).round() as i32;
        let margin = (MINI_DEFAULT_MARGIN * 1.25).round() as i32;
        assert_eq!(sx + pad_x + pill_w, -margin);
        assert_eq!(sy, 48);
        assert_eq!(sy + pad_top, 48 + pad_top);
    }

    #[test]
    fn adaptive_queue_placement_picks_down_near_top_and_up_near_bottom() {
        // 1080p monitor with 40px taskbar -> work area [0, 1040], scale 1.0
        // Pill near top (`mini_y = 0`, `pill = [64, 128]`): opens Down with exact 8px gap.
        let (side_top, qy_top) = compute_queue_placement(0, 1.0, 0, 1040, None);
        assert_eq!(side_top, QueueSide::Down);
        assert_eq!(qy_top + 24, 128 + 8); // card_top == 136, queue_win_y == 112

        // Exact flush boundary for Down: pill_bottom = 1040 - 312 = 728 -> mini_y = 600.
        let (side_edge, qy_edge) = compute_queue_placement(600, 1.0, 0, 1040, None);
        assert_eq!(side_edge, QueueSide::Down);
        assert_eq!(qy_edge + 24 + 304, 1040);

        // 1px past Down boundary (`mini_y = 601`, `pill_top = 665`, `pill_bottom = 729`): flips cleanly Up!
        let (side_flip, qy_flip) = compute_queue_placement(601, 1.0, 0, 1040, None);
        assert_eq!(side_flip, QueueSide::Up);
        assert_eq!(qy_flip + 24 + 304, 665 - 8); // card_bottom == pill_top - 8px

        // Pill resting right above the taskbar (`mini_y = 900`, `pill = [964, 1028]`): opens Up!
        let (side_bottom, qy_bottom) = compute_queue_placement(900, 1.0, 0, 1040, None);
        assert_eq!(side_bottom, QueueSide::Up);
        let card_top = qy_bottom + 24;
        assert_eq!(card_top, 964 - 8 - 304); // 652
        assert_eq!(card_top + 304, 964 - 8); // 956

        // High-DPI (1.5x) secondary monitor with negative Y work area [-1440, -60]
        let (side_hidpi, qy_hidpi) = compute_queue_placement(-300, 1.5, -1440, -60, None);
        assert_eq!(side_hidpi, QueueSide::Up);
        let pill_top = -300 + (MINI_PAD_TOP * 1.5).round() as i32;
        let card_h = (MINI_QUEUE_PANEL_HEIGHT * 1.5).round() as i32;
        let gap = (MINI_QUEUE_GAP * 1.5).round() as i32;
        let q_pad_top = (MINI_QUEUE_PAD_TOP * 1.5).round() as i32;
        assert_eq!(qy_hidpi + q_pad_top + card_h, pill_top - gap);
    }

    #[test]
    fn adaptive_queue_placement_handles_tight_screens_and_drag_hysteresis() {
        // Tight screen (`[0, 420]`): neither Down nor Up fits 312px cleanly -> picks side with more space & clamps.
        let (side_more_below, qy_more_below) = compute_queue_placement(100, 1.0, 0, 420, None);
        // pill = [164, 228]: space_below = 192 > space_above = 164 -> Down, clamped to [0, 116]
        assert_eq!(side_more_below, QueueSide::Down);
        assert_eq!(qy_more_below + 24, 420 - 304);

        let (side_more_above, qy_more_above) = compute_queue_placement(160, 1.0, 0, 420, None);
        // pill = [224, 288]: space_above = 224 > space_below = 132 -> Up, clamped to wa_top (0)
        assert_eq!(side_more_above, QueueSide::Up);
        assert_eq!(qy_more_above + 24, 0);

        // Ultra-short screen smaller than card_h (`[40, 260]`): never panics, clamps card_top to wa_top.
        let (_, qy_ultra) = compute_queue_placement(80, 1.0, 40, 260, None);
        assert_eq!(qy_ultra + 24, 40);

        // Live drag hysteresis (`preferred_side = Some(cur)`):
        // Opened Up near bottom, then dragged to middle (`mini_y = 400`, both Up and Down fit) -> KEEPS Up (zero jitter!).
        let (drag_keep_up, qy_keep_up) =
            compute_queue_placement(400, 1.0, 0, 1040, Some(QueueSide::Up));
        assert_eq!(drag_keep_up, QueueSide::Up);
        assert_eq!(qy_keep_up + 24 + 304, (400 + 64) - 8);

        // Continue dragging toward top (`mini_y = 200`, `pill_top = 264 < 312`) -> Up no longer fits, flips cleanly to Down!
        let (drag_flip_down, qy_flip_down) =
            compute_queue_placement(200, 1.0, 0, 1040, Some(QueueSide::Up));
        assert_eq!(drag_flip_down, QueueSide::Down);
        assert_eq!(qy_flip_down + 24, (200 + 64 + 64) + 8);

        // Opened Down near top, dragged to middle (`mini_y = 400`) -> KEEPS Down (zero jitter!).
        let (drag_keep_down, _) =
            compute_queue_placement(400, 1.0, 0, 1040, Some(QueueSide::Down));
        assert_eq!(drag_keep_down, QueueSide::Down);

        // Dragged near bottom (`mini_y = 700`, `pill_bottom = 828`) -> Down no longer fits, flips cleanly to Up!
        let (drag_flip_up, qy_flip_up) =
            compute_queue_placement(700, 1.0, 0, 1040, Some(QueueSide::Down));
        assert_eq!(drag_flip_up, QueueSide::Up);
        assert_eq!(qy_flip_up + 24 + 304, (700 + 64) - 8);
    }

    #[test]
    fn dual_window_interactive_zones_isolate_pill_and_queue_without_overlap_blocking() {
        let win_w = 648.0; // pill_w = 600

        // 1. `mini-player` pill body & left/right resize handles -> interactive
        assert!(point_in_pill_interactive_zone(
            MINI_PAD_X + 300.0,
            MINI_PAD_TOP + 32.0,
            win_w,
            false,
            false
        ));
        assert!(point_in_pill_interactive_zone(
            MINI_PAD_X - 3.0,
            MINI_PAD_TOP + 32.0,
            win_w,
            false,
            false
        ));
        assert!(point_in_pill_interactive_zone(
            MINI_PAD_X + 600.0 + 3.0,
            MINI_PAD_TOP + 32.0,
            win_w,
            false,
            false
        ));

        // 2. Top seek/volume corridor:
        //    - Idle -> click-through
        assert!(!point_in_pill_interactive_zone(
            MINI_PAD_X + 300.0,
            MINI_PAD_TOP - 20.0,
            win_w,
            false,
            false
        ));
        //    - Engaged with queue closed or Down -> interactive!
        assert!(point_in_pill_interactive_zone(
            MINI_PAD_X + 300.0,
            MINI_PAD_TOP - 20.0,
            win_w,
            true,
            false
        ));
        //    - Engaged with queue ABOVE (`queue_open && side == Up`) -> DISABLED (click-through)!
        assert!(!point_in_pill_interactive_zone(
            MINI_PAD_X + 300.0,
            MINI_PAD_TOP - 20.0,
            win_w,
            true,
            true
        ));
        //    - Bottom shadow margin of `mini-player` -> always click-through (never has a queue zone!)
        assert!(!point_in_pill_interactive_zone(
            MINI_PAD_X + 300.0,
            MINI_WINDOW_HEIGHT - 8.0,
            win_w,
            true,
            false
        ));

        // 3. `mini-queue` 28px-radius card hit-test (`[24 - 6, 24 + 600 + 6]` x `[24 - 2, 24 + 304 + 2]`):
        assert!(point_in_queue_card(
            MINI_QUEUE_PAD_X + 300.0,
            MINI_QUEUE_PAD_TOP + 150.0,
            win_w
        ));
        // Left & right resize handles on queue card -> interactive!
        assert!(point_in_queue_card(
            MINI_QUEUE_PAD_X - 4.0,
            MINI_QUEUE_PAD_TOP + 150.0,
            win_w
        ));
        assert!(point_in_queue_card(
            MINI_QUEUE_PAD_X + 600.0 + 4.0,
            MINI_QUEUE_PAD_TOP + 150.0,
            win_w
        ));
        // Top shadow margin -> click-through
        assert!(!point_in_queue_card(MINI_QUEUE_PAD_X + 300.0, 10.0, win_w));
        // Outer rounded corner outside 28px radius -> click-through
        assert!(!point_in_queue_card(
            MINI_QUEUE_PAD_X - 4.0,
            MINI_QUEUE_PAD_TOP,
            win_w
        ));
        // Bottom 24px shadow margin (`y = 328..352`, which overlaps the top 16px of `mini-player`'s pill
        // at `y = 336..352` when `side == Up`) -> strictly click-through!
        assert!(!point_in_queue_card(
            MINI_QUEUE_PAD_X + 300.0,
            MINI_QUEUE_PAD_TOP + MINI_QUEUE_PANEL_HEIGHT + 4.0, // y = 332 (in the 8px gap)
            win_w
        ));
        assert!(!point_in_queue_card(
            MINI_QUEUE_PAD_X + 300.0,
            MINI_QUEUE_PAD_TOP + MINI_QUEUE_PANEL_HEIGHT + 12.0, // y = 340 (directly over pill top!)
            win_w
        ));
    }

    #[test]
    fn click_through_poll_cadence_backs_off_only_when_stationary_and_far() {
        assert_eq!(click_through_poll_interval_ms(true, 0, false, false, 10, false), 16);
        assert_eq!(click_through_poll_interval_ms(false, 1, false, false, 10, false), 16);
        assert_eq!(click_through_poll_interval_ms(false, 0, true, true, 10, true), 16);
        assert_eq!(click_through_poll_interval_ms(false, 0, false, true, 10, true), 50);
        assert_eq!(click_through_poll_interval_ms(false, 0, false, false, 0, true), 50);
        assert_eq!(click_through_poll_interval_ms(false, 0, false, false, 3, true), 50);
        assert_eq!(click_through_poll_interval_ms(false, 0, false, false, 10, false), 50);
        assert_eq!(click_through_poll_interval_ms(false, 0, false, false, 4, true), 100);
    }

    #[test]
    fn backdrop_sync_deduplicates_both_targets_and_moved_capture_preserves_width() {
        let initial = SavedWindowState {
            x: 100,
            y: 100,
            width: 1280,
            height: 800,
            maximized: false,
            mini_x: Some(1300),
            mini_y: Some(0),
            mini_width: Some(560),
        };
        let ctrl = WindowModeController::new(Some(initial), None);

        let d1 = BackdropDims::new(560.0, 1.25);
        assert!(ctrl.record_pill_backdrop_sync(d1));
        assert!(!ctrl.record_pill_backdrop_sync(d1));
        assert!(ctrl.record_queue_backdrop_sync(d1));
        assert!(!ctrl.record_queue_backdrop_sync(d1));

        let d2 = BackdropDims::new(620.0, 1.25);
        assert!(ctrl.record_pill_backdrop_sync(d2));
        assert!(ctrl.record_queue_backdrop_sync(d2));

        // Lightweight Moved capture stores stationary pill X/Y directly while preserving saved width.
        ctrl.capture_mini_moved_position(1420, 740);
        let snap = ctrl.snapshot().unwrap();
        assert_eq!(snap.mini_x, Some(1420));
        assert_eq!(snap.mini_y, Some(740));
        assert_eq!(snap.mini_width, Some(560));
    }

    #[test]
    fn geometry_and_state_guards_handle_be12_counterexamples_without_panic() {
        // 1. Float rounding edge case where `left + r > right - r` previously panicked in `.clamp()`.
        assert!(point_in_rounded_rect(
            0.5,
            0.0,
            -0.6 * f64::EPSILON,
            -10.0,
            1.0,
            10.0,
            10.0
        ));
        // Inverted, zero-width, negative-radius, and NaN rects never panic.
        assert!(!point_in_rounded_rect(0.0, 0.0, 10.0, 0.0, 5.0, 10.0, 4.0));
        assert!(!point_in_rounded_rect(f64::NAN, 0.0, 0.0, 0.0, 10.0, 10.0, 4.0));
        assert!(point_in_rounded_rect(5.0, 5.0, 0.0, 0.0, 10.0, 10.0, -5.0));

        // 2. Extreme i32 coordinates and huge/infinite DPI scales never overflow or panic.
        let _ = compute_default_mini_position(-1920, 0, 1920, 520.0, f64::INFINITY);
        let _ = compute_default_mini_position(i32::MAX, i32::MIN, i32::MAX, 520.0, 1e10);
        let _ = compute_queue_placement(i32::MAX, 1e10, i32::MIN, i32::MAX, None);
        let _ = compute_queue_placement(i32::MIN, f64::NAN, 0, 1040, Some(QueueSide::Up));

        // 3. load_window_state rejects extreme main coordinates and sanitizes extreme mini coordinates.
        let tmp_dir = std::env::temp_dir();
        let bad_main = tmp_dir.join(format!("melodesk_be12_bad_{}.json", std::process::id()));
        std::fs::write(
            &bad_main,
            r#"{"x":2147483600,"y":0,"width":1280,"height":800,"maximized":false}"#,
        )
        .unwrap();
        assert!(load_window_state(&bad_main).is_none());
        let _ = std::fs::remove_file(&bad_main);

        let bad_mini = tmp_dir.join(format!("melodesk_be12_mini_{}.json", std::process::id()));
        std::fs::write(
            &bad_mini,
            r#"{"x":100,"y":100,"width":1280,"height":800,"maximized":false,"miniX":2147483600,"miniY":-2147483648}"#,
        )
        .unwrap();
        let loaded = load_window_state(&bad_mini).expect("valid main state should still load");
        assert_eq!(loaded.mini_x, None);
        assert_eq!(loaded.mini_y, None);
        let _ = std::fs::remove_file(&bad_mini);
    }

    #[test]
    fn queue_suspend_gen_and_raii_flag_guards_prevent_be13_and_be11_races() {
        let ctrl = WindowModeController::new(None, None);
        ctrl.inner.mini.store(true, Ordering::SeqCst);
        ctrl.inner.queue_ready.store(true, Ordering::SeqCst);
        let gen = ctrl.inner.mini_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let sgen = ctrl.inner.queue_suspend_gen.fetch_add(1, Ordering::SeqCst) + 1;
        assert!(ctrl.can_suspend_queue(gen, sgen));

        // Simulate set_queue_open(true) bumping queue_suspend_gen BEFORE queue_open becomes true:
        ctrl.inner.queue_suspend_gen.fetch_add(1, Ordering::SeqCst);
        assert!(!ctrl.is_queue_open());
        assert!(!ctrl.can_suspend_queue(gen, sgen));

        // BE-11 RAII guard always clears flag on early drop.
        assert!(!ctrl.inner.building.swap(true, Ordering::SeqCst));
        {
            let _g = AtomicFlagGuard(Arc::clone(&ctrl.inner.building));
            assert!(ctrl.inner.building.load(Ordering::SeqCst));
        }
        assert!(!ctrl.inner.building.load(Ordering::SeqCst));
    }

    #[test]
    fn fade_curve_alpha_interpolation_and_proportional_duration_are_monotonic_and_bounded() {
        assert_eq!(smooth_fade_progress(f64::NAN), 0.0);
        assert_eq!(smooth_fade_progress(f64::NEG_INFINITY), 0.0);
        assert_eq!(smooth_fade_progress(f64::INFINITY), 0.0);
        assert_eq!(smooth_fade_progress(-0.5), 0.0);
        assert_eq!(smooth_fade_progress(0.0), 0.0);
        assert!((smooth_fade_progress(0.5) - 0.5).abs() < 1e-12);
        assert_eq!(smooth_fade_progress(1.0), 1.0);
        assert_eq!(smooth_fade_progress(2.0), 1.0);

        let mut prev_p = -1.0;
        let mut prev_in = 0u8;
        let mut prev_out = 255u8;
        for step in 0..=100 {
            let t = f64::from(step) / 100.0;
            let p = smooth_fade_progress(t);
            assert!(p >= prev_p && (0.0..=1.0).contains(&p));
            prev_p = p;

            let a_in = interpolate_fade_alpha(0, 255, t);
            assert!(a_in >= prev_in);
            prev_in = a_in;

            let a_out = interpolate_fade_alpha(255, 0, t);
            assert!(a_out <= prev_out);
            prev_out = a_out;
        }
        assert_eq!(prev_in, 255);
        assert_eq!(prev_out, 0);

        // Mid-fade reversal endpoints & non-finite safety.
        assert_eq!(interpolate_fade_alpha(128, 255, 0.0), 128);
        assert_eq!(interpolate_fade_alpha(128, 255, f64::NAN), 128);
        assert_eq!(interpolate_fade_alpha(128, 255, 1.0), 255);
        assert_eq!(interpolate_fade_alpha(96, 0, 0.0), 96);
        assert_eq!(interpolate_fade_alpha(96, 0, 1.0), 0);
        assert_eq!(interpolate_fade_alpha(140, 140, 0.5), 140);

        // Proportional fade duration scales cleanly with remaining alpha delta.
        assert_eq!(proportional_fade_duration_ms(255, 0, 200), 200);
        assert_eq!(proportional_fade_duration_ms(0, 255, 200), 200);
        assert_eq!(proportional_fade_duration_ms(128, 0, 200), 100);
        assert_eq!(proportional_fade_duration_ms(200, 200, 200), 0);
        assert_eq!(proportional_fade_duration_ms(255, 0, 0), 0);
        assert_eq!(proportional_fade_duration_ms(1, 0, 200), 16);
    }

    #[test]
    fn mini_reveal_barrier_wire_types_and_generation_cancellation_prevent_races() {
        assert_eq!(
            serde_json::to_string(&MiniReadyStatus {
                native_blur: true,
                reduced_motion: false,
            })
            .unwrap(),
            r#"{"nativeBlur":true,"reducedMotion":false}"#
        );
        assert_eq!(
            serde_json::to_string(&MiniRevealEvent {
                reduced_motion: true,
            })
            .unwrap(),
            r#"{"reducedMotion":true}"#
        );
        assert_eq!(
            serde_json::to_string(&MiniPrepareEvent {
                reduced_motion: false,
                seq: 7,
            })
            .unwrap(),
            r#"{"reducedMotion":false,"seq":7}"#
        );

        let ctrl = WindowModeController::new(None, None);
        ctrl.inner.mini.store(true, Ordering::SeqCst);
        let gen = ctrl.inner.mini_gen.fetch_add(1, Ordering::SeqCst) + 1;

        // Neither side ready -> blocked.
        assert!(!ctrl.should_begin_mini_reveal(gen));

        // Only mini_prepared -> still waiting for main fade-out.
        ctrl.inner.mini_prepared.store(true, Ordering::SeqCst);
        assert!(!ctrl.should_begin_mini_reveal(gen));

        // Both mini_prepared and mini_main_fade_done -> barrier opens!
        ctrl.inner.mini_main_fade_done.store(true, Ordering::SeqCst);
        assert!(ctrl.should_begin_mini_reveal(gen));

        // Stale generation (rapid toggle/exit) immediately invalidates barrier.
        let next_gen = ctrl.inner.mini_gen.fetch_add(1, Ordering::SeqCst) + 1;
        assert!(!ctrl.should_begin_mini_reveal(gen));
        assert!(ctrl.should_begin_mini_reveal(next_gen));

        // Resetting flags clears all transition atomics cleanly.
        ctrl.inner.mini_uncloaked.store(true, Ordering::SeqCst);
        ctrl.inner.mini_commit_acked.store(true, Ordering::SeqCst);
        ctrl.inner.mini_reduced_motion.store(true, Ordering::SeqCst);
        ctrl.reset_mini_transition_flags();
        assert!(!ctrl.should_begin_mini_reveal(next_gen));
        assert!(!ctrl.inner.mini_uncloaked.load(Ordering::SeqCst));
        assert!(!ctrl.inner.mini_commit_acked.load(Ordering::SeqCst));
        assert!(!ctrl.inner.mini_reduced_motion.load(Ordering::SeqCst));

        // Persistent parked reuse: `reset_queue_session_flags` preserves live `queue_hwnd` & `queue_ready`,
        // and `can_suspend_mini` / `can_suspend_queue` allow idle suspend when parked in main mode
        // while strictly invalidating stale tokens when `mini_gen` or `mini_suspend_gen` changes.
        ctrl.inner.queue_hwnd.store(12345, Ordering::SeqCst);
        ctrl.inner.queue_ready.store(true, Ordering::SeqCst);
        ctrl.inner.queue_open.store(true, Ordering::SeqCst);
        ctrl.inner.mini.store(false, Ordering::SeqCst);
        let park_gen = ctrl.inner.mini_gen.fetch_add(1, Ordering::SeqCst) + 1;
        ctrl.reset_queue_session_flags();
        assert!(!ctrl.is_queue_open());
        assert_eq!(ctrl.inner.queue_hwnd.load(Ordering::SeqCst), 12345);
        assert!(ctrl.inner.queue_ready.load(Ordering::SeqCst));

        let m_sgen = ctrl.inner.mini_suspend_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let q_sgen = ctrl.inner.queue_suspend_gen.fetch_add(1, Ordering::SeqCst) + 1;
        assert!(ctrl.can_suspend_mini(park_gen, m_sgen));
        assert!(ctrl.can_suspend_queue(park_gen, q_sgen));

        // Re-entering mini mode bumps mini_gen and immediately cancels both parked suspends!
        ctrl.inner.mini.store(true, Ordering::SeqCst);
        let _reenter_gen = ctrl.inner.mini_gen.fetch_add(1, Ordering::SeqCst) + 1;
        assert!(!ctrl.can_suspend_mini(park_gen, m_sgen));
        assert!(!ctrl.can_suspend_queue(park_gen, q_sgen));
    }

    #[cfg(windows)]
    #[test]
    fn windows_layered_alpha_ramp_completes_and_honors_mid_flight_cancellation() {
        use std::sync::atomic::AtomicUsize;
        use windows::Win32::Foundation::COLORREF;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, GetLayeredWindowAttributes,
            LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, WS_EX_TOOLWINDOW, WS_POPUP,
        };
        use windows_core::{w, PCWSTR};

        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                100,
                100,
                None,
                None,
                None,
                None,
            )
            .expect("CreateWindowExW for alpha ramp test");

            assert_eq!(
                crate::suspend::ensure_hwnd_layered_alpha_on_ui_thread(hwnd, 255),
                255
            );
            assert!(run_layered_alpha_ramp(hwnd.0 as isize, 255, 0, 24, 0, || true));

            let mut key = COLORREF(0);
            let mut alpha = 255u8;
            let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
            GetLayeredWindowAttributes(
                hwnd,
                Some(&mut key),
                Some(&mut alpha),
                Some(&mut flags),
            )
            .expect("GetLayeredWindowAttributes after ramp");
            assert_ne!(flags.0 & LWA_ALPHA.0, 0);
            assert_eq!(alpha, 0);

            // Verify immediate mid-flight cancellation returns false without snapping to 255.
            let checks = AtomicUsize::new(0);
            let completed = run_layered_alpha_ramp(hwnd.0 as isize, 0, 255, 200, 2, || {
                checks.fetch_add(1, Ordering::SeqCst) < 1
            });
            assert!(!completed);

            crate::suspend::restore_hwnd_settled_on_ui_thread(hwnd);
            let _ = DestroyWindow(hwnd);
        }
    }
}
