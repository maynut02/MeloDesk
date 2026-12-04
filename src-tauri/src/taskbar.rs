//! Windows 작업 표시줄 통합:
//! - 재생 중인 곡에 맞춰 Win32 창 제목을 `곡 제목 - 아티스트`(대기 시 `MeloDesk`)로 동기화
//! - 작업 표시줄 미리보기 하단에 `이전 곡` · `재생/일시정지` · `다음 곡` 네이티브 툴바(`ITaskbarList3`) 부착
//! - 최소화 시 WebView2 저전력 절전(`SetIsVisible(false)` + `TrySuspend`)을 유지하면서도 검은 화면 대신
//!   앨범아트 카드(재생 곡 있음) 또는 최소화 직전 앱 화면 캡처(재생 곡 없음)를 DWM 커스텀 썸네일로 제공

use crate::audio::lock_unpoison;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, WebviewWindow};

const DEFAULT_TITLE: &str = "MeloDesk";
const MAX_ART_BYTES: usize = 4 * 1024 * 1024;
const ART_FETCH_TIMEOUT: Duration = Duration::from_secs(6);
const MAX_SNAPSHOT_DIM: u32 = 640;
const MAX_ART_DIM: u32 = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskbarAction {
    Previous,
    TogglePlayPause,
    Next,
}

type ActionHandler = Arc<dyn Fn(TaskbarAction) + Send + Sync>;

#[derive(Clone)]
struct CachedBitmap {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

#[derive(Clone)]
struct CachedArtwork {
    url: String,
    bitmap: CachedBitmap,
    ambient_rgb: (u8, u8, u8),
}

struct SnapshotSlot {
    bitmap: CachedBitmap,
    captured_at: Instant,
}

struct TaskbarShared {
    hwnd_raw: AtomicIsize,
    has_track: AtomicBool,
    playing: AtomicBool,
    minimized_iconic: AtomicBool,
    art_fetch_gen: AtomicU64,
    last_title: Mutex<String>,
    album_art: Mutex<Option<CachedArtwork>>,
    window_snapshot: Mutex<Option<SnapshotSlot>>,
    http: reqwest::Client,
    on_action: RwLock<Option<ActionHandler>>,
}

/// 창 제목 문자열을 만든다. 곡 제목·아티스트가 모두 있으면 `곡 제목 - 아티스트`,
/// 하나만 있으면 그 값, 둘 다 비어 있으면 `MeloDesk`를 돌려준다.
pub fn format_window_title(title: &str, artist: &str) -> String {
    let t = title.trim();
    let a = artist.trim();
    match (t.is_empty(), a.is_empty()) {
        (false, false) => format!("{t} - {a}"),
        (false, true) => t.to_string(),
        (true, false) => a.to_string(),
        (true, true) => DEFAULT_TITLE.to_string(),
    }
}

#[derive(Clone)]
pub struct TaskbarController {
    shared: Arc<TaskbarShared>,
}

impl TaskbarController {
    pub fn new(http: reqwest::Client) -> Self {
        Self {
            shared: Arc::new(TaskbarShared {
                hwnd_raw: AtomicIsize::new(0),
                has_track: AtomicBool::new(false),
                playing: AtomicBool::new(false),
                minimized_iconic: AtomicBool::new(false),
                art_fetch_gen: AtomicU64::new(0),
                last_title: Mutex::new(DEFAULT_TITLE.to_string()),
                album_art: Mutex::new(None),
                window_snapshot: Mutex::new(None),
                http,
                on_action: RwLock::new(None),
            }),
        }
    }

    /// 메인 창 HWND에 서브클래싱(`ITaskbarList3` 툴바 + DWM 커스텀 썸네일)을 연결한다.
    pub fn attach(&self, win: &WebviewWindow, on_action: ActionHandler) {
        *self
            .shared
            .on_action
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(on_action);
        #[cfg(windows)]
        imp::attach(win, Arc::clone(&self.shared));
        #[cfg(not(windows))]
        let _ = win;
    }

    /// 현재 활성 곡의 앨범아트가 이미 디코딩되어 준비돼 있는지 여부.
    pub fn has_ready_album_art(&self) -> bool {
        self.shared.has_track.load(Ordering::Acquire)
            && lock_unpoison(&self.shared.album_art).is_some()
    }

    /// 최근 `max_age` 이내에 최소화 직전 앱 화면 스냅샷을 찍어 두었는지 여부.
    pub fn has_recent_snapshot(&self, max_age: Duration) -> bool {
        lock_unpoison(&self.shared.window_snapshot)
            .as_ref()
            .is_some_and(|slot| slot.captured_at.elapsed() <= max_age)
    }

    /// 재생 상태(곡 로드 여부·재생 중 여부)를 작업 표시줄 툴바 버튼에 반영한다.
    pub fn on_playback_state(&self, app: &AppHandle, has_track: bool, playing: bool) {
        let prev_track = self.shared.has_track.swap(has_track, Ordering::AcqRel);
        let prev_playing = self.shared.playing.swap(playing, Ordering::AcqRel);

        if !has_track && prev_track {
            self.shared.art_fetch_gen.fetch_add(1, Ordering::AcqRel);
            *lock_unpoison(&self.shared.album_art) = None;
            self.apply_window_title(app, DEFAULT_TITLE);
            #[cfg(windows)]
            imp::post_invalidate_thumb(&self.shared);
        }

        if prev_track != has_track || prev_playing != playing {
            #[cfg(windows)]
            imp::post_sync_toolbar(&self.shared);
        }
    }

    /// 현재 재생 곡의 제목·아티스트·썸네일 URL이 바뀌었을 때 창 제목과 최소화 앨범아트 캐시를 갱신한다.
    pub fn on_metadata(
        &self,
        app: &AppHandle,
        title: &str,
        artist: &str,
        thumbnail_url: Option<&str>,
    ) {
        let next_title = format_window_title(title, artist);
        self.apply_window_title(app, &next_title);

        let allowed_url = thumbnail_url
            .map(str::trim)
            .filter(|u| !u.is_empty() && crate::audio::smtc::is_allowed_thumbnail_url(u));

        let Some(url) = allowed_url else {
            if title.trim().is_empty() && artist.trim().is_empty() {
                self.shared.art_fetch_gen.fetch_add(1, Ordering::AcqRel);
                *lock_unpoison(&self.shared.album_art) = None;
                #[cfg(windows)]
                imp::post_invalidate_thumb(&self.shared);
            }
            return;
        };

        if lock_unpoison(&self.shared.album_art)
            .as_ref()
            .is_some_and(|a| a.url == url)
        {
            return;
        }

        let gen = self.shared.art_fetch_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let shared = Arc::clone(&self.shared);
        let url_owned = url.to_string();
        tauri::async_runtime::spawn(async move {
            let Some(bytes) = fetch_thumbnail_bytes(&shared.http, &url_owned).await else {
                return;
            };
            if shared.art_fetch_gen.load(Ordering::Acquire) != gen {
                return;
            }
            let decoded = tokio::task::spawn_blocking(move || {
                #[cfg(windows)]
                {
                    imp::decode_image_to_bgra(&bytes, MAX_ART_DIM)
                }
                #[cfg(not(windows))]
                {
                    let _ = bytes;
                    None::<CachedBitmap>
                }
            })
            .await
            .ok()
            .flatten();

            let Some(raw) = decoded else {
                return;
            };
            if shared.art_fetch_gen.load(Ordering::Acquire) != gen {
                return;
            }
            let cropped = crop_letterboxed_thumbnail(raw);
            let ambient_rgb = extract_ambient_rgb(&cropped);
            *lock_unpoison(&shared.album_art) = Some(CachedArtwork {
                url: url_owned,
                bitmap: cropped,
                ambient_rgb,
            });
            #[cfg(windows)]
            imp::post_invalidate_thumb(&shared);
        });
    }

    /// 최소화 커스텀 썸네일 모드를 켜거나(`true`) 끈다(`false`).
    /// 창이 열려 있는 동안은 꺼 두어 Windows DWM 기본 라이브 미리보기를 그대로 사용한다.
    pub fn set_minimized_preview(&self, enabled: bool) {
        let prev = self.shared.minimized_iconic.swap(enabled, Ordering::AcqRel);
        if prev != enabled {
            #[cfg(windows)]
            imp::post_set_iconic(&self.shared, enabled);
        } else if enabled {
            #[cfg(windows)]
            imp::post_invalidate_thumb(&self.shared);
        }
    }

    /// WebView2 현재 화면을 PNG로 캡처해 최소화 직전 미리보기 스냅샷으로 저장한다(최대 `timeout` 대기).
    pub async fn capture_window_snapshot(&self, win: &WebviewWindow, timeout: Duration) {
        #[cfg(windows)]
        imp::capture_window_snapshot(win, Arc::clone(&self.shared), timeout).await;
        #[cfg(not(windows))]
        let _ = (win, timeout);
    }

    /// 최소화 이벤트 경로에서 WebView2를 숨기기 직전 비동기로 화면 캡처를 시도하고,
    /// 완료(또는 타임아웃) 직후 `on_done`을 실행한다.
    pub fn capture_then<F>(&self, win: WebviewWindow, timeout: Duration, on_done: F)
    where
        F: FnOnce() + Send + 'static,
    {
        if self.has_ready_album_art() || self.has_recent_snapshot(Duration::from_secs(2)) {
            on_done();
            return;
        }
        let ctrl = self.clone();
        tauri::async_runtime::spawn(async move {
            ctrl.capture_window_snapshot(&win, timeout).await;
            on_done();
        });
    }

    fn apply_window_title(&self, app: &AppHandle, next: &str) {
        {
            let mut guard = lock_unpoison(&self.shared.last_title);
            if *guard == next {
                return;
            }
            *guard = next.to_string();
        }
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.set_title(next);
        }
    }
}

async fn fetch_thumbnail_bytes(http: &reqwest::Client, url: &str) -> Option<Vec<u8>> {
    let resp = http.get(url).timeout(ART_FETCH_TIMEOUT).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    if let Some(len) = resp.content_length() {
        if len as usize > MAX_ART_BYTES {
            return None;
        }
    }
    let mut bytes = Vec::with_capacity(
        resp.content_length()
            .map(|n| (n as usize).min(256 * 1024))
            .unwrap_or(64 * 1024),
    );
    let mut resp = resp;
    while let Ok(Some(chunk)) = resp.chunk().await {
        if bytes.len().saturating_add(chunk.len()) > MAX_ART_BYTES {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.is_empty() {
        None
    } else {
        Some(bytes)
    }
}

/// YouTube `hqdefault.jpg` 등 4:3 이미지 상하단에 검은 레터박스가 있으면 안쪽 16:9 영역만 잘라낸다.
fn crop_letterboxed_thumbnail(bmp: CachedBitmap) -> CachedBitmap {
    let w = bmp.width as usize;
    let h = bmp.height as usize;
    if w < 16 || h < 16 || bmp.bgra.len() < w * h * 4 {
        return bmp;
    }
    // 4:3 비율 근사치(1.28 ~ 1.38)인 경우에만 상하 12.5% 검은 띠를 검사한다.
    let ratio = w as f32 / h as f32;
    if !(1.28..=1.38).contains(&ratio) {
        return bmp;
    }
    let band = (h / 8).max(1);
    let band_avg_luma = |y_start: usize, y_end: usize| -> f32 {
        let mut sum = 0u64;
        let mut count = 0u64;
        for y in y_start..y_end {
            for x in (0..w).step_by(4) {
                let idx = (y * w + x) * 4;
                let b = bmp.bgra[idx] as u64;
                let g = bmp.bgra[idx + 1] as u64;
                let r = bmp.bgra[idx + 2] as u64;
                sum += (r * 299 + g * 587 + b * 114) / 1000;
                count += 1;
            }
        }
        if count == 0 {
            255.0
        } else {
            sum as f32 / count as f32
        }
    };
    if band_avg_luma(0, band) > 18.0 || band_avg_luma(h - band, h) > 18.0 {
        return bmp;
    }
    let new_h = h.saturating_sub(band * 2);
    if new_h < 16 {
        return bmp;
    }
    let start_byte = band * w * 4;
    let end_byte = (band + new_h) * w * 4;
    CachedBitmap {
        width: bmp.width,
        height: new_h as u32,
        bgra: bmp.bgra[start_byte..end_byte].to_vec(),
    }
}

/// 앨범아트 중앙 60% 영역의 평균 색을 추출해 다크 테마 배경 틴트에 쓸 RGB를 구한다.
fn extract_ambient_rgb(bmp: &CachedBitmap) -> (u8, u8, u8) {
    let w = bmp.width as usize;
    let h = bmp.height as usize;
    if w == 0 || h == 0 || bmp.bgra.len() < w * h * 4 {
        return (18, 20, 28);
    }
    let x0 = w / 5;
    let x1 = (w * 4 / 5).max(x0 + 1);
    let y0 = h / 5;
    let y1 = (h * 4 / 5).max(y0 + 1);
    let step_x = ((x1 - x0) / 24).max(1);
    let step_y = ((y1 - y0) / 24).max(1);
    let (mut r_sum, mut g_sum, mut b_sum, mut n) = (0u64, 0u64, 0u64, 0u64);
    let mut y = y0;
    while y < y1 {
        let mut x = x0;
        while x < x1 {
            let idx = (y * w + x) * 4;
            b_sum += bmp.bgra[idx] as u64;
            g_sum += bmp.bgra[idx + 1] as u64;
            r_sum += bmp.bgra[idx + 2] as u64;
            n += 1;
            x += step_x;
        }
        y += step_y;
    }
    if n == 0 {
        return (18, 20, 28);
    }
    let r = (r_sum / n) as f32;
    let g = (g_sum / n) as f32;
    let b = (b_sum / n) as f32;
    // MeloDesk 기본 다크 바탕(#12141c)에 34% 비율로 은은하게 섞어 어두운 앰비언트 배경색을 만든다.
    let mix = |base: f32, c: f32| -> u8 { (base * 0.66 + c * 0.34).clamp(14.0, 96.0) as u8 };
    (mix(18.0, r), mix(20.0, g), mix(28.0, b))
}

/// 원본 비율을 유지하면서 `(max_w, max_h)` 안에 딱 맞는 정수 크기를 계산한다.
fn fit_dimensions(src_w: u32, src_h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    if src_w == 0 || src_h == 0 || max_w == 0 || max_h == 0 {
        return (max_w.max(1), max_h.max(1));
    }
    let scale_w = max_w as f64 / src_w as f64;
    let scale_h = max_h as f64 / src_h as f64;
    let scale = scale_w.min(scale_h);
    let out_w = ((src_w as f64 * scale).round() as u32).clamp(1, max_w);
    let out_h = ((src_h as f64 * scale).round() as u32).clamp(1, max_h);
    (out_w, out_h)
}

/// BGRA 이미지를 박스/바이리니어 보간으로 고품질 리샘플링한다(알파는 불투명 255).
fn resample_bgra_opaque(src: &CachedBitmap, dst_w: u32, dst_h: u32) -> Vec<u8> {
    let sw = src.width as usize;
    let sh = src.height as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let mut out = vec![0u8; dw * dh * 4];
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 || src.bgra.len() < sw * sh * 4 {
        return out;
    }

    let scale_x = sw as f32 / dw as f32;
    let scale_y = sh as f32 / dh as f32;
    let downscaling = scale_x > 1.25 || scale_y > 1.25;

    for dy in 0..dh {
        for dx in 0..dw {
            let (b, g, r) = if downscaling {
                let x0 = ((dx as f32) * scale_x).floor() as usize;
                let x1 = (((dx + 1) as f32) * scale_x).ceil() as usize;
                let y0 = ((dy as f32) * scale_y).floor() as usize;
                let y1 = (((dy + 1) as f32) * scale_y).ceil() as usize;
                let x1 = x1.min(sw).max(x0 + 1);
                let y1 = y1.min(sh).max(y0 + 1);
                let (mut bs, mut gs, mut rs, mut cnt) = (0u32, 0u32, 0u32, 0u32);
                for sy in y0..y1 {
                    let row = sy * sw;
                    for sx in x0..x1 {
                        let i = (row + sx) * 4;
                        bs += src.bgra[i] as u32;
                        gs += src.bgra[i + 1] as u32;
                        rs += src.bgra[i + 2] as u32;
                        cnt += 1;
                    }
                }
                let cnt = cnt.max(1);
                ((bs / cnt) as u8, (gs / cnt) as u8, (rs / cnt) as u8)
            } else {
                let sx = ((dx as f32 + 0.5) * scale_x - 0.5).clamp(0.0, (sw - 1) as f32);
                let sy = ((dy as f32 + 0.5) * scale_y - 0.5).clamp(0.0, (sh - 1) as f32);
                let x0 = sx.floor() as usize;
                let y0 = sy.floor() as usize;
                let x1 = (x0 + 1).min(sw - 1);
                let y1 = (y0 + 1).min(sh - 1);
                let fx = sx - x0 as f32;
                let fy = sy - y0 as f32;
                let sample = |ch: usize| -> u8 {
                    let p00 = src.bgra[(y0 * sw + x0) * 4 + ch] as f32;
                    let p10 = src.bgra[(y0 * sw + x1) * 4 + ch] as f32;
                    let p01 = src.bgra[(y1 * sw + x0) * 4 + ch] as f32;
                    let p11 = src.bgra[(y1 * sw + x1) * 4 + ch] as f32;
                    let top = p00 + (p10 - p00) * fx;
                    let bot = p01 + (p11 - p01) * fx;
                    (top + (bot - top) * fy).round().clamp(0.0, 255.0) as u8
                };
                (sample(0), sample(1), sample(2))
            };
            let oi = (dy * dw + dx) * 4;
            out[oi] = b;
            out[oi + 1] = g;
            out[oi + 2] = r;
            out[oi + 3] = 255;
        }
    }
    out
}

/// 앨범아트 카드 BGRA 비트맵을 합성한다: 앰비언트 그라데이션 배경 + 은은한 그림자 + 둥근 모서리 커버.
fn compose_album_art_card(art: &CachedArtwork, max_w: u32, max_h: u32) -> (u32, u32, Vec<u8>) {
    let w = max_w.max(1) as usize;
    let h = max_h.max(1) as usize;
    let mut canvas = vec![0u8; w * h * 4];
    let (ar, ag, ab) = art.ambient_rgb;

    // 1. 중앙이 은은히 밝고 가장자리로 차분해지는 앰비언트 그라데이션 배경
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.45;
    let max_d = (cx * cx + cy * cy).sqrt().max(1.0);
    for y in 0..h {
        let dy = y as f32 - cy;
        let v_t = y as f32 / (h.max(1) as f32);
        for x in 0..w {
            let dx = x as f32 - cx;
            let rad = ((dx * dx + dy * dy).sqrt() / max_d).clamp(0.0, 1.0);
            let lift = (1.0 - rad) * 0.35 + (1.0 - v_t) * 0.12;
            let r = (ar as f32 * (0.72 + lift)).clamp(12.0, 128.0) as u8;
            let g = (ag as f32 * (0.72 + lift)).clamp(14.0, 128.0) as u8;
            let b = (ab as f32 * (0.72 + lift)).clamp(20.0, 138.0) as u8;
            let idx = (y * w + x) * 4;
            canvas[idx] = b;
            canvas[idx + 1] = g;
            canvas[idx + 2] = r;
            canvas[idx + 3] = 255;
        }
    }

    // 2. 커버 배치 영역 계산(세로 여백 ~7%, 원본 비율 유지)
    let pad = (h / 14).max(4);
    let inner_w = w.saturating_sub(pad * 2).max(1) as u32;
    let inner_h = h.saturating_sub(pad * 2).max(1) as u32;
    let (cw_u, ch_u) = fit_dimensions(art.bitmap.width, art.bitmap.height, inner_w, inner_h);
    let cw = cw_u as usize;
    let ch = ch_u as usize;
    let ox = (w.saturating_sub(cw)) / 2;
    let oy = (h.saturating_sub(ch)) / 2;
    let radius = ((cw.min(ch) as f32) * 0.09).clamp(3.0, 10.0);

    // 3. 커버 아래쪽 부드러운 드롭 섀도우
    let shadow_spread = (pad as f32 * 0.9).clamp(3.0, 10.0);
    let shadow_dy = (shadow_spread * 0.35).max(1.5);
    let s_y0 = oy.saturating_sub(shadow_spread.ceil() as usize);
    let s_y1 = (oy + ch + (shadow_spread + shadow_dy).ceil() as usize).min(h);
    let s_x0 = ox.saturating_sub(shadow_spread.ceil() as usize);
    let s_x1 = (ox + cw + shadow_spread.ceil() as usize).min(w);
    for y in s_y0..s_y1 {
        let ly = y as f32 - oy as f32 - shadow_dy;
        for x in s_x0..s_x1 {
            let lx = x as f32 - ox as f32;
            let d = rounded_rect_sdf(lx, ly, cw as f32, ch as f32, radius);
            if d > 0.0 && d < shadow_spread {
                let falloff = 1.0 - (d / shadow_spread);
                let alpha = falloff * falloff * 0.42;
                let idx = (y * w + x) * 4;
                canvas[idx] = (canvas[idx] as f32 * (1.0 - alpha)) as u8;
                canvas[idx + 1] = (canvas[idx + 1] as f32 * (1.0 - alpha)) as u8;
                canvas[idx + 2] = (canvas[idx + 2] as f32 * (1.0 - alpha)) as u8;
            }
        }
    }

    // 4. 둥근 모서리 안티앨리어싱으로 리샘플링된 커버 합성
    let cover = resample_bgra_opaque(&art.bitmap, cw_u, ch_u);
    for cy_i in 0..ch {
        for cx_i in 0..cw {
            let d = rounded_rect_sdf(
                cx_i as f32 + 0.5,
                cy_i as f32 + 0.5,
                cw as f32,
                ch as f32,
                radius,
            );
            if d >= 0.75 {
                continue;
            }
            let cov = (0.5 - d).clamp(0.0, 1.0);
            let si = (cy_i * cw + cx_i) * 4;
            let di = ((oy + cy_i) * w + (ox + cx_i)) * 4;
            // 커버 가장자리 1px 은은한 하이라이트 윤곽선
            let border = if d > -1.25 && d < 0.25 { 0.10 } else { 0.0 };
            for ch_i in 0..3 {
                let src_c = cover[si + ch_i] as f32 * (1.0 - border) + 255.0 * border;
                let dst_c = canvas[di + ch_i] as f32;
                canvas[di + ch_i] = (dst_c + (src_c - dst_c) * cov).round().clamp(0.0, 255.0) as u8;
            }
            canvas[di + 3] = 255;
        }
    }

    (max_w.max(1), max_h.max(1), canvas)
}

/// 스냅샷·앨범아트가 아직 모두 없을 때 쓰는 최후 폴백 카드(단순 깨진 검정 대신 차분한 다크 그라데이션).
fn compose_fallback_card(max_w: u32, max_h: u32) -> (u32, u32, Vec<u8>) {
    let w = max_w.max(1) as usize;
    let h = max_h.max(1) as usize;
    let mut canvas = vec![0u8; w * h * 4];
    for y in 0..h {
        let t = y as f32 / h.max(1) as f32;
        let r = (26.0 - 8.0 * t) as u8;
        let g = (30.0 - 10.0 * t) as u8;
        let b = (44.0 - 16.0 * t) as u8;
        for x in 0..w {
            let idx = (y * w + x) * 4;
            canvas[idx] = b;
            canvas[idx + 1] = g;
            canvas[idx + 2] = r;
            canvas[idx + 3] = 255;
        }
    }
    (max_w.max(1), max_h.max(1), canvas)
}

/// 둥근 사각형의 부호 있는 거리 함수(음수: 내부, 양수: 외부).
#[inline]
fn rounded_rect_sdf(px: f32, py: f32, w: f32, h: f32, r: f32) -> f32 {
    let half_w = w * 0.5;
    let half_h = h * 0.5;
    let r = r.min(half_w).min(half_h);
    let qx = (px - half_w).abs() - (half_w - r);
    let qy = (py - half_h).abs() - (half_h - r);
    let out = qx.max(0.0).hypot(qy.max(0.0));
    let inside = qx.max(qy).min(0.0);
    out + inside - r
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolbarGlyph {
    Previous,
    Play,
    Pause,
    Next,
}

/// 4x4 슈퍼샘플링(SSAA)으로 작업 표시줄 툴바용 32x32 안티앨리어싱 BGRA 아이콘 픽셀을 생성한다.
fn rasterize_toolbar_glyph(glyph: ToolbarGlyph, size: usize, light_taskbar: bool) -> Vec<u8> {
    let mut bgra = vec![0u8; size * size * 4];
    let (cr, cg, cb): (f32, f32, f32) = if light_taskbar {
        (28.0, 28.0, 28.0)
    } else {
        (255.0, 255.0, 255.0)
    };
    const SS: usize = 4;
    let inv = 1.0 / (size * SS) as f32;

    for y in 0..size {
        for x in 0..size {
            let mut hits = 0u32;
            for sy in 0..SS {
                let ny = ((y * SS + sy) as f32 + 0.5) * inv;
                for sx in 0..SS {
                    let nx = ((x * SS + sx) as f32 + 0.5) * inv;
                    if glyph_contains(glyph, nx, ny) {
                        hits += 1;
                    }
                }
            }
            if hits == 0 {
                continue;
            }
            let alpha = hits as f32 / (SS * SS) as f32;
            let idx = (y * size + x) * 4;
            // Premultiplied BGRA for 32-bit alpha HICON
            bgra[idx] = (cb * alpha).round() as u8;
            bgra[idx + 1] = (cg * alpha).round() as u8;
            bgra[idx + 2] = (cr * alpha).round() as u8;
            bgra[idx + 3] = (255.0 * alpha).round() as u8;
        }
    }
    bgra
}

#[inline]
fn point_in_rounded_box(x: f32, y: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> bool {
    rounded_rect_sdf(x - x0, y - y0, x1 - x0, y1 - y0, r) <= 0.0
}

#[inline]
fn point_in_triangle(p: (f32, f32), a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> bool {
    let d1 = (p.0 - b.0) * (a.1 - b.1) - (a.0 - b.0) * (p.1 - b.1);
    let d2 = (p.0 - c.0) * (b.1 - c.1) - (b.0 - c.0) * (p.1 - c.1);
    let d3 = (p.0 - a.0) * (c.1 - a.1) - (c.0 - a.0) * (p.1 - a.1);
    let has_neg = (d1 < 0.0) || (d2 < 0.0) || (d3 < 0.0);
    let has_pos = (d1 > 0.0) || (d2 > 0.0) || (d3 > 0.0);
    !(has_neg && has_pos)
}

#[inline]
fn glyph_contains(glyph: ToolbarGlyph, x: f32, y: f32) -> bool {
    let p = (x, y);
    match glyph {
        // 광학 중심 보정된 재생 삼각형(살짝 오른쪽으로 치우친 시각 중심 맞춤)
        ToolbarGlyph::Play => point_in_triangle(p, (0.28, 0.18), (0.28, 0.82), (0.80, 0.50)),
        // 둥근 모서리 일시정지 두 막대
        ToolbarGlyph::Pause => {
            point_in_rounded_box(x, y, 0.25, 0.20, 0.43, 0.80, 0.05)
                || point_in_rounded_box(x, y, 0.57, 0.20, 0.75, 0.80, 0.05)
        }
        // 이전 곡: 왼쪽 수직 막대 + 왼쪽 향 삼각형
        ToolbarGlyph::Previous => {
            point_in_rounded_box(x, y, 0.20, 0.22, 0.31, 0.78, 0.04)
                || point_in_triangle(p, (0.34, 0.50), (0.78, 0.22), (0.78, 0.78))
        }
        // 다음 곡: 오른쪽 향 삼각형 + 오른쪽 수직 막대
        ToolbarGlyph::Next => {
            point_in_triangle(p, (0.22, 0.22), (0.22, 0.78), (0.66, 0.50))
                || point_in_rounded_box(x, y, 0.69, 0.22, 0.80, 0.78, 0.04)
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::{
        compose_album_art_card, compose_fallback_card, fit_dimensions, rasterize_toolbar_glyph,
        resample_bgra_opaque, CachedBitmap, SnapshotSlot, TaskbarAction, TaskbarShared,
        ToolbarGlyph, MAX_SNAPSHOT_DIM,
    };
    use crate::audio::lock_unpoison;
    use std::ffi::c_void;
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use tauri::WebviewWindow;
    use webview2_com::CapturePreviewCompletedHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG;
    use windows::Win32::Foundation::{
        GlobalFree, HGLOBAL, HWND, LPARAM, LRESULT, S_FALSE, S_OK, WPARAM,
    };
    use windows::Win32::Graphics::Dwm::{
        DwmInvalidateIconicBitmaps, DwmSetIconicLivePreviewBitmap, DwmSetIconicThumbnail,
        DwmSetWindowAttribute, DWMWA_FORCE_ICONIC_REPRESENTATION, DWMWA_HAS_ICONIC_BITMAP,
    };
    use windows::Win32::Graphics::Gdi::{
        CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        DIB_RGB_COLORS, HBITMAP,
    };
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICImagingFactory,
        WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
        WICDecodeMetadataCacheOnLoad,
    };
    use windows::Win32::System::Com::StructuredStorage::{
        CreateStreamOnHGlobal, GetHGlobalFromStream,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED, STATFLAG_NONAME, STATSTG,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::System::Registry::{
        RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD,
    };
    use windows::Win32::UI::Shell::{
        DefSubclassProc, ITaskbarList3, RemoveWindowSubclass, SetWindowSubclass, TaskbarList,
        THBF_DISABLED, THBF_ENABLED, THBN_CLICKED, THB_FLAGS, THB_ICON, THB_TOOLTIP, THUMBBUTTON,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateIconIndirect, DestroyIcon, GetClientRect, PostMessageW, RegisterWindowMessageW,
        HICON, ICONINFO, WM_APP, WM_COMMAND, WM_DWMSENDICONICLIVEPREVIEWBITMAP,
        WM_DWMSENDICONICTHUMBNAIL, WM_NCDESTROY, WM_SETTINGCHANGE,
    };
    use windows_core::{w, BOOL};

    const SUBCLASS_ID: usize = 0x4D45_4C4F; // "MELO"
    const BTN_PREV: u32 = 1001;
    const BTN_PLAY_PAUSE: u32 = 1002;
    const BTN_NEXT: u32 = 1003;

    const WM_TASKBAR_SYNC_TOOLBAR: u32 = WM_APP + 0x41;
    const WM_TASKBAR_SET_ICONIC: u32 = WM_APP + 0x42;
    const WM_TASKBAR_INVALIDATE_THUMB: u32 = WM_APP + 0x43;

    struct ComGuard(bool);
    impl ComGuard {
        unsafe fn init_mta() -> Self {
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            Self(hr == S_OK || hr == S_FALSE)
        }
    }
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    struct ToolbarIcons {
        prev: HICON,
        play: HICON,
        pause: HICON,
        next: HICON,
        light_taskbar: bool,
    }

    impl ToolbarIcons {
        unsafe fn create(light_taskbar: bool) -> Self {
            const ICON_SIZE: usize = 32;
            Self {
                prev: create_hicon_from_bgra(
                    &rasterize_toolbar_glyph(ToolbarGlyph::Previous, ICON_SIZE, light_taskbar),
                    ICON_SIZE as u32,
                ),
                play: create_hicon_from_bgra(
                    &rasterize_toolbar_glyph(ToolbarGlyph::Play, ICON_SIZE, light_taskbar),
                    ICON_SIZE as u32,
                ),
                pause: create_hicon_from_bgra(
                    &rasterize_toolbar_glyph(ToolbarGlyph::Pause, ICON_SIZE, light_taskbar),
                    ICON_SIZE as u32,
                ),
                next: create_hicon_from_bgra(
                    &rasterize_toolbar_glyph(ToolbarGlyph::Next, ICON_SIZE, light_taskbar),
                    ICON_SIZE as u32,
                ),
                light_taskbar,
            }
        }
    }

    impl Drop for ToolbarIcons {
        fn drop(&mut self) {
            unsafe {
                for icon in [self.prev, self.play, self.pause, self.next] {
                    if !icon.is_invalid() {
                        let _ = DestroyIcon(icon);
                    }
                }
            }
        }
    }

    /// UI 스레드(HWND STA) 전용 서브클래스 상태. COM 객체와 HICON을 안전하게 한 스레드에만 묶어 둔다.
    struct UiSubclassState {
        shared: Arc<TaskbarShared>,
        taskbar_created_msg: u32,
        taskbar: Option<ITaskbarList3>,
        toolbar_added: bool,
        icons: ToolbarIcons,
    }

    impl UiSubclassState {
        unsafe fn ensure_taskbar(&mut self) -> Option<&ITaskbarList3> {
            if self.taskbar.is_none() {
                if let Ok(tb) =
                    CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER)
                {
                    if tb.HrInit().is_ok() {
                        self.taskbar = Some(tb);
                    }
                }
            }
            self.taskbar.as_ref()
        }

        unsafe fn sync_toolbar(&mut self, hwnd: HWND, force_readd: bool) {
            if force_readd {
                self.toolbar_added = false;
            }
            let has_track = self.shared.has_track.load(Ordering::Acquire);
            let playing = self.shared.playing.load(Ordering::Acquire);
            let buttons = build_thumb_buttons(&self.icons, has_track, playing);
            let Some(tb) = self.ensure_taskbar().cloned() else {
                return;
            };
            if !self.toolbar_added {
                if tb.ThumbBarAddButtons(hwnd, &buttons).is_ok() {
                    self.toolbar_added = true;
                }
            } else if tb.ThumbBarUpdateButtons(hwnd, &buttons).is_err() {
                // Explorer 재시작 등으로 버튼이 사라졌을 때 재등록을 시도한다.
                if tb.ThumbBarAddButtons(hwnd, &buttons).is_ok() {
                    self.toolbar_added = true;
                }
            }
        }

        unsafe fn refresh_theme_if_changed(&mut self, hwnd: HWND) {
            let next_light = is_light_taskbar();
            if next_light != self.icons.light_taskbar {
                self.icons = ToolbarIcons::create(next_light);
                self.sync_toolbar(hwnd, false);
            }
        }
    }

    pub fn attach(win: &WebviewWindow, shared: Arc<TaskbarShared>) {
        let Ok(raw_hwnd) = win.hwnd() else {
            return;
        };
        let hwnd_val = raw_hwnd.0 as isize;
        shared.hwnd_raw.store(hwnd_val, Ordering::Release);

        let shared_ui = Arc::clone(&shared);
        let _ = win.run_on_main_thread(move || unsafe {
            let hwnd = HWND(hwnd_val as *mut c_void);
            let taskbar_created_msg = RegisterWindowMessageW(w!("TaskbarButtonCreated"));
            let icons = ToolbarIcons::create(is_light_taskbar());
            let mut state = Box::new(UiSubclassState {
                shared: shared_ui,
                taskbar_created_msg,
                taskbar: None,
                toolbar_added: false,
                icons,
            });
            // 창이 이미 작업 표시줄에 등록돼 있다면 즉시 툴바 부착을 시도한다.
            state.sync_toolbar(hwnd, false);
            let raw_ptr = Box::into_raw(state);
            if !SetWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID, raw_ptr as usize).as_bool()
            {
                drop(Box::from_raw(raw_ptr));
            }
        });
    }

    pub fn post_sync_toolbar(shared: &TaskbarShared) {
        post_to_hwnd(shared, WM_TASKBAR_SYNC_TOOLBAR, WPARAM(0), LPARAM(0));
    }

    pub fn post_set_iconic(shared: &TaskbarShared, enabled: bool) {
        post_to_hwnd(
            shared,
            WM_TASKBAR_SET_ICONIC,
            WPARAM(usize::from(enabled)),
            LPARAM(0),
        );
    }

    pub fn post_invalidate_thumb(shared: &TaskbarShared) {
        if shared.minimized_iconic.load(Ordering::Acquire) {
            post_to_hwnd(shared, WM_TASKBAR_INVALIDATE_THUMB, WPARAM(0), LPARAM(0));
        }
    }

    fn post_to_hwnd(shared: &TaskbarShared, msg: u32, wparam: WPARAM, lparam: LPARAM) {
        let raw = shared.hwnd_raw.load(Ordering::Acquire);
        if raw == 0 {
            return;
        }
        unsafe {
            let _ = PostMessageW(Some(HWND(raw as *mut c_void)), msg, wparam, lparam);
        }
    }

    unsafe extern "system" fn subclass_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _uid_subclass: usize,
        dw_ref_data: usize,
    ) -> LRESULT {
        if dw_ref_data == 0 {
            return DefSubclassProc(hwnd, msg, wparam, lparam);
        }
        let state = &mut *(dw_ref_data as *mut UiSubclassState);

        if state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg {
            state.sync_toolbar(hwnd, true);
            return DefSubclassProc(hwnd, msg, wparam, lparam);
        }

        match msg {
            WM_TASKBAR_SYNC_TOOLBAR => {
                state.sync_toolbar(hwnd, false);
                return LRESULT(0);
            }
            WM_TASKBAR_SET_ICONIC => {
                let enabled = wparam.0 != 0;
                apply_iconic_attributes(hwnd, enabled);
                return LRESULT(0);
            }
            WM_TASKBAR_INVALIDATE_THUMB => {
                if state.shared.minimized_iconic.load(Ordering::Acquire) {
                    let _ = DwmInvalidateIconicBitmaps(hwnd);
                }
                return LRESULT(0);
            }
            WM_SETTINGCHANGE => {
                state.refresh_theme_if_changed(hwnd);
            }
            WM_COMMAND => {
                let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
                let id = (wparam.0 & 0xFFFF) as u32;
                if code == THBN_CLICKED {
                    let action = match id {
                        BTN_PREV => Some(TaskbarAction::Previous),
                        BTN_PLAY_PAUSE => Some(TaskbarAction::TogglePlayPause),
                        BTN_NEXT => Some(TaskbarAction::Next),
                        _ => None,
                    };
                    if let Some(action) = action {
                        if let Some(cb) = state
                            .shared
                            .on_action
                            .read()
                            .unwrap_or_else(|e| e.into_inner())
                            .clone()
                        {
                            // WndProc를 막지 않도록 즉시 호출하되, 무거운 I/O는 백그라운드 경로로 넘긴다.
                            cb(action);
                        }
                        return LRESULT(0);
                    }
                }
            }
            WM_DWMSENDICONICTHUMBNAIL => {
                // MSDN 스펙: WM_DWMSENDICONICTHUMBNAIL은 HIWORD(lParam) = max_width, LOWORD(lParam) = max_height!
                let max_w = (((lparam.0 as usize) >> 16) & 0xFFFF) as u32;
                let max_h = ((lparam.0 as usize) & 0xFFFF) as u32;
                if max_w > 0 && max_h > 0 {
                    send_iconic_thumbnail(hwnd, &state.shared, max_w, max_h);
                }
                return LRESULT(0);
            }
            WM_DWMSENDICONICLIVEPREVIEWBITMAP => {
                send_iconic_live_preview(hwnd, &state.shared);
                return LRESULT(0);
            }
            WM_NCDESTROY => {
                state.shared.hwnd_raw.store(0, Ordering::Release);
                let _ = RemoveWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID);
                let res = DefSubclassProc(hwnd, msg, wparam, lparam);
                drop(Box::from_raw(dw_ref_data as *mut UiSubclassState));
                return res;
            }
            _ => {}
        }

        DefSubclassProc(hwnd, msg, wparam, lparam)
    }

    unsafe fn apply_iconic_attributes(hwnd: HWND, enabled: bool) {
        let val = BOOL::from(enabled);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_FORCE_ICONIC_REPRESENTATION,
            (&val as *const BOOL).cast(),
            std::mem::size_of::<BOOL>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_HAS_ICONIC_BITMAP,
            (&val as *const BOOL).cast(),
            std::mem::size_of::<BOOL>() as u32,
        );
        if enabled {
            let _ = DwmInvalidateIconicBitmaps(hwnd);
        }
    }

    unsafe fn send_iconic_thumbnail(
        hwnd: HWND,
        shared: &TaskbarShared,
        max_w: u32,
        max_h: u32,
    ) {
        let (w, h, bgra) = render_preview_bitmap(shared, max_w, max_h);
        if let Some(hbmp) = create_dib_32(w, h, &bgra) {
            let _ = DwmSetIconicThumbnail(hwnd, hbmp, 0);
            let _ = DeleteObject(hbmp.into());
        }
    }

    unsafe fn send_iconic_live_preview(hwnd: HWND, shared: &TaskbarShared) {
        let mut rect = windows::Win32::Foundation::RECT::default();
        let (max_w, max_h) = if GetClientRect(hwnd, &mut rect).is_ok()
            && rect.right > rect.left
            && rect.bottom > rect.top
        {
            (
                ((rect.right - rect.left) as u32).min(800),
                ((rect.bottom - rect.top) as u32).min(600),
            )
        } else {
            (640, 400)
        };
        let (w, h, bgra) = render_preview_bitmap(shared, max_w, max_h);
        if let Some(hbmp) = create_dib_32(w, h, &bgra) {
            let _ = DwmSetIconicLivePreviewBitmap(hwnd, hbmp, None, 0);
            let _ = DeleteObject(hbmp.into());
        }
    }

    fn render_preview_bitmap(
        shared: &TaskbarShared,
        max_w: u32,
        max_h: u32,
    ) -> (u32, u32, Vec<u8>) {
        // 1순위: 활성 곡의 앨범아트(최소화 중 곡이 넘어가도 최신 앨범아트로 자동 갱신)
        if shared.has_track.load(Ordering::Acquire) {
            if let Some(art) = lock_unpoison(&shared.album_art).clone() {
                return compose_album_art_card(&art, max_w, max_h);
            }
        }
        // 2순위: 최소화 직전 캡처한 앱 화면 스냅샷(비율 유지)
        if let Some(snap) = lock_unpoison(&shared.window_snapshot)
            .as_ref()
            .map(|s| s.bitmap.clone())
        {
            let (out_w, out_h) = fit_dimensions(snap.width, snap.height, max_w, max_h);
            let pixels = resample_bgra_opaque(&snap, out_w, out_h);
            return (out_w, out_h, pixels);
        }
        // 3순위: 폴백 다크 그라데이션 카드
        compose_fallback_card(max_w, max_h)
    }

    fn write_tip(dst: &mut [u16; 260], text: &str) {
        dst.fill(0);
        for (slot, unit) in dst.iter_mut().take(259).zip(text.encode_utf16()) {
            *slot = unit;
        }
    }

    fn build_thumb_buttons(
        icons: &ToolbarIcons,
        has_track: bool,
        playing: bool,
    ) -> [THUMBBUTTON; 3] {
        let flags = if has_track {
            THBF_ENABLED
        } else {
            THBF_DISABLED
        };
        let mask = THB_ICON | THB_TOOLTIP | THB_FLAGS;

        let mut prev = THUMBBUTTON {
            dwMask: mask,
            iId: BTN_PREV,
            hIcon: icons.prev,
            dwFlags: flags,
            ..Default::default()
        };
        write_tip(&mut prev.szTip, "이전 곡");

        let mut toggle = THUMBBUTTON {
            dwMask: mask,
            iId: BTN_PLAY_PAUSE,
            hIcon: if playing { icons.pause } else { icons.play },
            dwFlags: flags,
            ..Default::default()
        };
        write_tip(&mut toggle.szTip, if playing { "일시정지" } else { "재생" });

        let mut next = THUMBBUTTON {
            dwMask: mask,
            iId: BTN_NEXT,
            hIcon: icons.next,
            dwFlags: flags,
            ..Default::default()
        };
        write_tip(&mut next.szTip, "다음 곡");

        [prev, toggle, next]
    }

    unsafe fn is_light_taskbar() -> bool {
        let mut val: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let status = RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut val as *mut u32).cast()),
            Some(&mut size),
        );
        status.is_ok() && val == 1
    }

    unsafe fn create_dib_32(width: u32, height: u32, bgra: &[u8]) -> Option<HBITMAP> {
        let expected = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        if bgra.len() < expected || width == 0 || height == 0 {
            return None;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                // 음수 높이 = top-down DIB (버퍼 행 순서와 일치)
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let hbmp = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        if bits.is_null() {
            let _ = DeleteObject(hbmp.into());
            return None;
        }
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits.cast::<u8>(), expected);
        Some(hbmp)
    }

    unsafe fn create_hicon_from_bgra(bgra: &[u8], size: u32) -> HICON {
        let Some(color_bmp) = create_dib_32(size, size, bgra) else {
            return HICON::default();
        };
        let mask_bmp = CreateBitmap(size as i32, size as i32, 1, 1, None);
        if mask_bmp.is_invalid() {
            let _ = DeleteObject(color_bmp.into());
            return HICON::default();
        }
        let info = ICONINFO {
            fIcon: BOOL(1),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let icon = CreateIconIndirect(&info).unwrap_or_default();
        let _ = DeleteObject(color_bmp.into());
        let _ = DeleteObject(mask_bmp.into());
        icon
    }

    #[cfg(test)]
    pub(super) unsafe fn test_create_hicon(bgra: &[u8], size: u32) -> HICON {
        create_hicon_from_bgra(bgra, size)
    }

    /// Windows Imaging Component(WIC)로 PNG/JPEG/WebP 바이트를 BGRA 비트맵으로 디코딩한다.
    pub(super) fn decode_image_to_bgra(bytes: &[u8], max_dim: u32) -> Option<CachedBitmap> {
        if bytes.is_empty() {
            return None;
        }
        unsafe {
            let _com = ComGuard::init_mta();
            let hglobal = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).ok()?;
            let ptr = GlobalLock(hglobal);
            if ptr.is_null() {
                let _ = GlobalFree(Some(hglobal));
                return None;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
            let _ = GlobalUnlock(hglobal);

            let Ok(stream) = CreateStreamOnHGlobal(hglobal, true) else {
                let _ = GlobalFree(Some(hglobal));
                return None;
            };
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
            let decoder = factory
                .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
                .ok()?;
            let frame = decoder.GetFrame(0).ok()?;
            let (mut src_w, mut src_h) = (0u32, 0u32);
            frame.GetSize(&mut src_w, &mut src_h).ok()?;
            if src_w == 0 || src_h == 0 || src_w > 8192 || src_h > 8192 {
                return None;
            }

            let (dst_w, dst_h) = if src_w > max_dim || src_h > max_dim {
                fit_dimensions(src_w, src_h, max_dim, max_dim)
            } else {
                (src_w, src_h)
            };

            let converter = factory.CreateFormatConverter().ok()?;
            if dst_w != src_w || dst_h != src_h {
                let scaler = factory.CreateBitmapScaler().ok()?;
                scaler
                    .Initialize(&frame, dst_w, dst_h, WICBitmapInterpolationModeFant)
                    .ok()?;
                converter
                    .Initialize(
                        &scaler,
                        &GUID_WICPixelFormat32bppBGRA,
                        WICBitmapDitherTypeNone,
                        None,
                        0.0,
                        WICBitmapPaletteTypeCustom,
                    )
                    .ok()?;
            } else {
                converter
                    .Initialize(
                        &frame,
                        &GUID_WICPixelFormat32bppBGRA,
                        WICBitmapDitherTypeNone,
                        None,
                        0.0,
                        WICBitmapPaletteTypeCustom,
                    )
                    .ok()?;
            }

            let stride = dst_w.checked_mul(4)?;
            let buf_len = (stride as usize).checked_mul(dst_h as usize)?;
            let mut bgra = vec![0u8; buf_len];
            converter
                .CopyPixels(std::ptr::null(), stride, &mut bgra)
                .ok()?;

            Some(CachedBitmap {
                width: dst_w,
                height: dst_h,
                bgra,
            })
        }
    }

    pub(super) async fn capture_window_snapshot(
        win: &WebviewWindow,
        shared: Arc<TaskbarShared>,
        timeout: Duration,
    ) {
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let tx = Arc::new(std::sync::Mutex::new(Some(tx)));
        let tx_outer = Arc::clone(&tx);
        let shared_outer = Arc::clone(&shared);

        let scheduled = win.with_webview(move |wv| unsafe {
            let Ok(core) = wv.controller().CoreWebView2() else {
                if let Some(sender) = lock_unpoison(&tx_outer).take() {
                    let _ = sender.send(());
                }
                return;
            };
            let Ok(stream) = CreateStreamOnHGlobal(HGLOBAL::default(), true) else {
                if let Some(sender) = lock_unpoison(&tx_outer).take() {
                    let _ = sender.send(());
                }
                return;
            };
            let stream_cb = stream.clone();
            let tx_cb = Arc::clone(&tx_outer);
            let shared_cb = Arc::clone(&shared_outer);
            let handler =
                CapturePreviewCompletedHandler::create(Box::new(move |res: windows_core::Result<()>| {
                    let bytes = if res.is_ok() {
                        read_stream_bytes(&stream_cb)
                    } else {
                        None
                    };
                if let Some(png_bytes) = bytes {
                    // 타임아웃을 넘겨 뒤늦게 도착하더라도 디코딩 후 썸네일을 즉시 갱신한다.
                    tauri::async_runtime::spawn(async move {
                        let decoded = tokio::task::spawn_blocking(move || {
                            decode_image_to_bgra(&png_bytes, MAX_SNAPSHOT_DIM)
                        })
                        .await
                        .ok()
                        .flatten();
                        if let Some(bitmap) = decoded {
                            *lock_unpoison(&shared_cb.window_snapshot) = Some(SnapshotSlot {
                                bitmap,
                                captured_at: Instant::now(),
                            });
                            post_invalidate_thumb(&shared_cb);
                        }
                        if let Some(sender) = lock_unpoison(&tx_cb).take() {
                            let _ = sender.send(());
                        }
                    });
                } else if let Some(sender) = lock_unpoison(&tx_cb).take() {
                    let _ = sender.send(());
                }
                Ok(())
            }));
            if core
                .CapturePreview(COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG, &stream, &handler)
                .is_err()
            {
                if let Some(sender) = lock_unpoison(&tx_outer).take() {
                    let _ = sender.send(());
                }
            }
        });

        if scheduled.is_err() {
            return;
        }
        let _ = tokio::time::timeout(timeout, rx).await;
    }

    unsafe fn read_stream_bytes(stream: &windows::Win32::System::Com::IStream) -> Option<Vec<u8>> {
        let mut stat = STATSTG::default();
        stream.Stat(&mut stat, STATFLAG_NONAME).ok()?;
        let len = usize::try_from(stat.cbSize).ok()?;
        if len == 0 || len > 16 * 1024 * 1024 {
            return None;
        }
        let hglobal = GetHGlobalFromStream(stream).ok()?;
        let ptr = GlobalLock(hglobal);
        if ptr.is_null() {
            return None;
        }
        let slice = std::slice::from_raw_parts(ptr.cast::<u8>(), len);
        let out = slice.to_vec();
        let _ = GlobalUnlock(hglobal);
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_window_title_handles_all_combinations() {
        assert_eq!(
            format_window_title("Reborn", "리하츠 (Re:Hearts)"),
            "Reborn - 리하츠 (Re:Hearts)"
        );
        assert_eq!(format_window_title("  Reborn  ", "  "), "Reborn");
        assert_eq!(format_window_title("", "Artist Only"), "Artist Only");
        assert_eq!(format_window_title("   ", ""), "MeloDesk");
    }

    #[test]
    fn fit_dimensions_preserves_aspect_within_bounds() {
        assert_eq!(fit_dimensions(1280, 860, 200, 120), (179, 120));
        assert_eq!(fit_dimensions(544, 544, 300, 180), (180, 180));
        assert_eq!(fit_dimensions(1600, 900, 200, 200), (200, 113));
    }

    #[test]
    fn crop_letterboxed_thumbnail_strips_4_3_black_bars_only() {
        // 64x48 (4:3) with top/bottom 6-row black bars and bright center
        let (w, h) = (64usize, 48usize);
        let mut bgra = vec![0u8; w * h * 4];
        for y in 6..(h - 6) {
            for x in 0..w {
                let i = (y * w + x) * 4;
                bgra[i] = 180;
                bgra[i + 1] = 140;
                bgra[i + 2] = 200;
                bgra[i + 3] = 255;
            }
        }
        let cropped = crop_letterboxed_thumbnail(CachedBitmap {
            width: w as u32,
            height: h as u32,
            bgra,
        });
        assert_eq!((cropped.width, cropped.height), (64, 36));

        // 64x64 square cover art must not be cropped even if top/bottom are dark
        let sq = crop_letterboxed_thumbnail(CachedBitmap {
            width: 64,
            height: 64,
            bgra: vec![0u8; 64 * 64 * 4],
        });
        assert_eq!((sq.width, sq.height), (64, 64));
    }

    #[test]
    fn album_art_card_and_glyph_rasterizers_produce_valid_buffers() {
        let mut art_px = vec![0u8; 32 * 32 * 4];
        for px in art_px.chunks_exact_mut(4) {
            px.copy_from_slice(&[200, 120, 80, 255]);
        }
        let art = CachedArtwork {
            url: "https://lh3.googleusercontent.com/test".to_string(),
            bitmap: CachedBitmap {
                width: 32,
                height: 32,
                bgra: art_px,
            },
            ambient_rgb: extract_ambient_rgb(&CachedBitmap {
                width: 32,
                height: 32,
                bgra: [200, 120, 80, 255].repeat(32 * 32),
            }),
        };
        let (w, h, pixels) = compose_album_art_card(&art, 200, 120);
        assert_eq!((w, h), (200, 120));
        assert_eq!(pixels.len(), 200 * 120 * 4);
        assert!(pixels.chunks_exact(4).all(|px| px[3] == 255));

        for glyph in [
            ToolbarGlyph::Previous,
            ToolbarGlyph::Play,
            ToolbarGlyph::Pause,
            ToolbarGlyph::Next,
        ] {
            let dark_icon = rasterize_toolbar_glyph(glyph, 32, false);
            let light_icon = rasterize_toolbar_glyph(glyph, 32, true);
            assert_eq!(dark_icon.len(), 32 * 32 * 4);
            assert!(dark_icon.chunks_exact(4).any(|px| px[3] == 255));
            assert!(light_icon.chunks_exact(4).any(|px| px[3] == 255));
            // Light taskbar icons must be dark ink, dark taskbar icons must be bright ink.
            let max_dark_luma = dark_icon.chunks_exact(4).map(|px| px[2]).max().unwrap_or(0);
            let max_light_luma = light_icon.chunks_exact(4).map(|px| px[2]).max().unwrap_or(0);
            assert!(max_dark_luma > 240);
            assert!(max_light_luma <= 32);
        }
    }

    #[cfg(windows)]
    #[test]
    fn wic_decodes_png_and_creates_valid_dib_and_hicon() {
        // Minimal valid 1x1 red (#FF0000) opaque PNG
        const PNG_1X1_RED: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D,
            0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let bmp = imp::decode_image_to_bgra(PNG_1X1_RED, 64).expect("WIC should decode 1x1 PNG");
        assert_eq!((bmp.width, bmp.height), (1, 1));
        // BGRA for opaque red (#FF0000) is [0, 0, 255, 255]
        assert_eq!(bmp.bgra, vec![0, 0, 255, 255]);

        let icon_px = rasterize_toolbar_glyph(ToolbarGlyph::Play, 32, false);
        unsafe {
            let hicon = imp::test_create_hicon(&icon_px, 32);
            assert!(!hicon.is_invalid(), "CreateIconIndirect should return valid HICON");
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyIcon(hicon);
        }
    }
}
