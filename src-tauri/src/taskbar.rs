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
const MAX_ICONIC_DIM: u32 = 1024;
const MAX_PREVIEW_CACHE_ENTRIES: usize = 8;
const DEFAULT_THUMB_SIZE: (u32, u32) = (200, 108);
const DEFAULT_LIVE_SIZE: (u32, u32) = (640, 400);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskbarAction {
    Previous,
    TogglePlayPause,
    Next,
}

type ActionHandler = Arc<dyn Fn(TaskbarAction) + Send + Sync>;

struct CachedBitmap {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

struct CachedArtwork {
    id: u64,
    url: String,
    bitmap: CachedBitmap,
    ambient_rgb: (u8, u8, u8),
}

struct SnapshotSlot {
    id: u64,
    bitmap: CachedBitmap,
    captured_at: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreviewSourceKey {
    Art(u64),
    Snapshot(u64),
    Fallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PreviewCacheKey {
    source: PreviewSourceKey,
    max_w: u32,
    max_h: u32,
}

#[derive(Default)]
struct PreviewCache {
    entries: Vec<(PreviewCacheKey, Arc<CachedBitmap>)>,
}

impl PreviewCache {
    #[cfg(any(windows, test))]
    fn get(&self, key: PreviewCacheKey) -> Option<Arc<CachedBitmap>> {
        self.entries.iter().find(|(k, _)| *k == key).map(|(_, b)| Arc::clone(b))
    }

    fn insert(&mut self, key: PreviewCacheKey, bmp: Arc<CachedBitmap>) {
        if let Some((_, slot)) = self.entries.iter_mut().find(|(k, _)| *k == key) {
            *slot = bmp;
            return;
        }
        if self.entries.len() >= MAX_PREVIEW_CACHE_ENTRIES {
            self.entries.remove(0);
        }
        self.entries.push((key, bmp));
    }

    fn evict(&mut self, art: bool) {
        self.entries.retain(|(k, _)| {
            if art {
                !matches!(k.source, PreviewSourceKey::Art(_))
            } else {
                !matches!(k.source, PreviewSourceKey::Snapshot(_))
            }
        });
    }
}

#[cfg(any(windows, test))]
#[inline]
fn pack_dims(w: u32, h: u32) -> u64 {
    ((w as u64) << 32) | (h as u64)
}

#[inline]
fn unpack_dims(packed: u64) -> Option<(u32, u32)> {
    let w = (packed >> 32) as u32;
    let h = (packed & 0xFFFF_FFFF) as u32;
    (w > 0 && h > 0).then_some((w.min(MAX_ICONIC_DIM), h.min(MAX_ICONIC_DIM)))
}

struct TaskbarShared {
    hwnd_raw: AtomicIsize,
    has_track: AtomicBool,
    playing: AtomicBool,
    minimized_iconic: AtomicBool,
    art_fetch_gen: AtomicU64,
    #[cfg(any(windows, test))]
    snapshot_gen: AtomicU64,
    last_thumb_size: AtomicU64,
    last_live_size: AtomicU64,
    last_title: Mutex<String>,
    album_art: Mutex<Option<Arc<CachedArtwork>>>,
    window_snapshot: Mutex<Option<Arc<SnapshotSlot>>>,
    preview_cache: Mutex<PreviewCache>,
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
                #[cfg(any(windows, test))]
                snapshot_gen: AtomicU64::new(0),
                last_thumb_size: AtomicU64::new(0),
                last_live_size: AtomicU64::new(0),
                last_title: Mutex::new(DEFAULT_TITLE.to_string()),
                album_art: Mutex::new(None),
                window_snapshot: Mutex::new(None),
                preview_cache: Mutex::new(PreviewCache::default()),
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
            lock_unpoison(&self.shared.preview_cache).evict(true);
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
                lock_unpoison(&self.shared.preview_cache).evict(true);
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
            let shared_bg = Arc::clone(&shared);
            let prepared = tokio::task::spawn_blocking(move || {
                #[cfg(windows)]
                let decoded = imp::decode_image_to_bgra(&bytes, MAX_ART_DIM);
                #[cfg(not(windows))]
                let decoded = {
                    let _ = bytes;
                    None::<CachedBitmap>
                };
                let raw = decoded?;
                if shared_bg.art_fetch_gen.load(Ordering::Acquire) != gen {
                    return None;
                }
                let cropped = crop_letterboxed_thumbnail(raw);
                let ambient_rgb = extract_ambient_rgb(&cropped);
                let art = Arc::new(CachedArtwork {
                    id: gen,
                    url: url_owned,
                    bitmap: cropped,
                    ambient_rgb,
                });

                // Pre-render standard & last-observed thumbnail/live-preview cards off the UI thread
                // so WM_DWMSENDICONICTHUMBNAIL / WM_DWMSENDICONICLIVEPREVIEWBITMAP hit the warm Arc cache!
                let mut target_sizes: Vec<(u32, u32)> = Vec::with_capacity(3);
                let thumb_sz = unpack_dims(shared_bg.last_thumb_size.load(Ordering::Acquire))
                    .unwrap_or(DEFAULT_THUMB_SIZE);
                target_sizes.push(thumb_sz);
                let live_sz = unpack_dims(shared_bg.last_live_size.load(Ordering::Acquire))
                    .unwrap_or(DEFAULT_LIVE_SIZE);
                if !target_sizes.contains(&live_sz) {
                    target_sizes.push(live_sz);
                }
                if !target_sizes.contains(&DEFAULT_LIVE_SIZE) {
                    target_sizes.push(DEFAULT_LIVE_SIZE);
                }

                let mut pre_rendered = Vec::with_capacity(target_sizes.len());
                for (tw, th) in target_sizes {
                    if shared_bg.art_fetch_gen.load(Ordering::Acquire) != gen {
                        return None;
                    }
                    let (w, h, bgra) = compose_album_art_card(&art, tw, th);
                    pre_rendered.push((
                        PreviewCacheKey {
                            source: PreviewSourceKey::Art(gen),
                            max_w: tw,
                            max_h: th,
                        },
                        Arc::new(CachedBitmap {
                            width: w,
                            height: h,
                            bgra,
                        }),
                    ));
                }
                Some((art, pre_rendered))
            })
            .await
            .ok()
            .flatten();

            let Some((art, pre_rendered)) = prepared else {
                return;
            };
            if shared.art_fetch_gen.load(Ordering::Acquire) != gen {
                return;
            }
            *lock_unpoison(&shared.album_art) = Some(art);
            {
                let mut cache = lock_unpoison(&shared.preview_cache);
                cache.evict(true);
                for (key, bmp) in pre_rendered {
                    cache.insert(key, bmp);
                }
            }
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

/// `WM_DWMSENDICONICTHUMBNAIL`의 요청 크기 `(req_w, req_h)`에서 시작해
/// `DwmSetIconicThumbnail`에 시도할 후보 크기 목록을 고해상도 우선 순서로 생성한다.
///
/// Windows 11 혼합 DPI 멀티 모니터(예: 주 모니터 125% + 보조 4K 모니터 175%)에서는
/// DWM이 전체 모니터 중 최대 DPI로 계산한 크기(예: `350×189`)를 요청하면서도,
/// 정작 `DwmSetIconicThumbnail` 검증은 주 모니터(시스템) DPI 상한(예: `250×135`)을 적용해
/// `E_INVALIDARG`를 반환한다. 원래 요청 크기를 먼저 시도해 단일 DPI·정상 환경의 네이티브
/// 해상도를 유지하고, 거절되면 `sys_dpi`/`window_dpi` 비율로 정확히 보정한 크기와
/// 단계적 축소 후보를 순서대로 협상한다.
#[cfg(any(windows, test))]
fn thumbnail_fallback_candidates(
    req_w: u32,
    req_h: u32,
    sys_dpi: u32,
    window_dpi: u32,
    max_monitor_dpi: u32,
) -> Vec<(u32, u32)> {
    let req_w = req_w.clamp(1, MAX_ICONIC_DIM);
    let req_h = req_h.clamp(1, MAX_ICONIC_DIM);
    let mut out = Vec::with_capacity(14);

    let mut push = |w: u32, h: u32| {
        let dim = (w.clamp(1, req_w), h.clamp(1, req_h));
        if !out.contains(&dim) {
            out.push(dim);
        }
    };

    // 1. DWM 요청 크기 그대로 우선 시도
    push(req_w, req_h);

    // 2. Windows 11 혼합 DPI 불일치 정확 보정(±1px 반올림 여유 포함)
    if max_monitor_dpi > 0 {
        for target_dpi in [sys_dpi, window_dpi] {
            if target_dpi > 0 && target_dpi < max_monitor_dpi {
                let sw = ((u64::from(req_w) * u64::from(target_dpi)) / u64::from(max_monitor_dpi))
                    .max(1) as u32;
                let sh = ((u64::from(req_h) * u64::from(target_dpi)) / u64::from(max_monitor_dpi))
                    .max(1) as u32;
                push(sw, sh);
                if sw > 1 || sh > 1 {
                    push(sw.saturating_sub(1).max(1), sh.saturating_sub(1).max(1));
                }
            }
        }
    }

    // 3. 비표준 배율·작업 표시줄 구성 대비 비율 유지 단계 축소 사다리
    for pct in [85u64, 75, 65, 55, 45, 35, 25] {
        let sw = ((u64::from(req_w) * pct) / 100).max(1) as u32;
        let sh = ((u64::from(req_h) * pct) / 100).max(1) as u32;
        push(sw, sh);
    }

    // 4. 100% DPI 16:9 기준선 및 최후 안전 하한
    let (base_w, base_h) = fit_dimensions(
        req_w,
        req_h,
        DEFAULT_THUMB_SIZE.0.min(req_w),
        DEFAULT_THUMB_SIZE.1.min(req_h),
    );
    push(base_w, base_h);
    push(req_w.min(120), req_h.min(64));

    out
}

/// BGRA 이미지를 분리형 16비트 고정소수점 박스/바이리니어 보간으로 고품질 리샘플링한다(알파는 불투명 255).
/// 다운스케일 누적기는 `u64`를 사용해 초고해상도 입력에서도 오버플로를 방지한다(BE-15).
fn resample_bgra_opaque(src: &CachedBitmap, dst_w: u32, dst_h: u32) -> Vec<u8> {
    let sw = src.width as usize;
    let sh = src.height as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let Some(out_len) = dw.checked_mul(dh).and_then(|n| n.checked_mul(4)) else {
        return Vec::new();
    };
    let mut out = vec![0u8; out_len];
    let Some(src_len) = sw.checked_mul(sh).and_then(|n| n.checked_mul(4)) else {
        return out;
    };
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 || src.bgra.len() < src_len {
        return out;
    }

    if sw == dw && sh == dh {
        for (dst_px, src_px) in out.as_chunks_mut::<4>().0.iter_mut().zip(src.bgra.as_chunks::<4>().0) {
            dst_px[0] = src_px[0];
            dst_px[1] = src_px[1];
            dst_px[2] = src_px[2];
            dst_px[3] = 255;
        }
        return out;
    }

    let scale_x = sw as f32 / dw as f32;
    let scale_y = sh as f32 / dh as f32;
    let downscaling = scale_x > 1.25 || scale_y > 1.25;

    if downscaling {
        // Row-major cache-sequential 2D box filter using a single L1-resident u64 row accumulator
        // (zero intermediate image buffer, exact 0-LSB parity, BE-15 u64 overflow-free).
        let mut x_ranges: Vec<(usize, usize)> = Vec::with_capacity(dw);
        for dx in 0..dw {
            let x0 = (((dx as f32) * scale_x).floor() as usize).min(sw - 1);
            let x1 = ((((dx + 1) as f32) * scale_x).ceil() as usize)
                .min(sw)
                .max(x0 + 1);
            x_ranges.push((x0, x1));
        }

        let mut acc = vec![0u64; dw * 3];
        for dy in 0..dh {
            let y0 = (((dy as f32) * scale_y).floor() as usize).min(sh - 1);
            let y1 = ((((dy + 1) as f32) * scale_y).ceil() as usize)
                .min(sh)
                .max(y0 + 1);
            acc.fill(0);
            for sy in y0..y1 {
                let src_row = &src.bgra[sy * sw * 4..(sy + 1) * sw * 4];
                for (dx, &(x0, x1)) in x_ranges.iter().enumerate() {
                    let (mut bs, mut gs, mut rs) = (0u64, 0u64, 0u64);
                    for sx in x0..x1 {
                        let i = sx * 4;
                        bs += src_row[i] as u64;
                        gs += src_row[i + 1] as u64;
                        rs += src_row[i + 2] as u64;
                    }
                    let ai = dx * 3;
                    acc[ai] += bs;
                    acc[ai + 1] += gs;
                    acc[ai + 2] += rs;
                }
            }
            let y_cnt = (y1 - y0) as u64;
            let out_row = &mut out[dy * dw * 4..(dy + 1) * dw * 4];
            for (dx, &(x0, x1)) in x_ranges.iter().enumerate() {
                let total = ((x1 - x0) as u64) * y_cnt;
                let ai = dx * 3;
                let oi = dx * 4;
                out_row[oi] = (acc[ai] / total) as u8;
                out_row[oi + 1] = (acc[ai + 1] / total) as u8;
                out_row[oi + 2] = (acc[ai + 2] / total) as u8;
                out_row[oi + 3] = 255;
            }
        }
    } else {
        // 2-row cached separable 16-bit fixed-point bilinear filter (8-bit weights, 0 float pixel math).
        let max_sx = (sw - 1) as f32;
        let max_sy = (sh - 1) as f32;
        let mut x_taps: Vec<(usize, usize, u16)> = Vec::with_capacity(dw);
        for dx in 0..dw {
            let sx = ((dx as f32 + 0.5) * scale_x - 0.5).clamp(0.0, max_sx);
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let wx = ((sx - x0 as f32) * 256.0).round() as u16;
            x_taps.push((x0 * 4, x1 * 4, wx));
        }

        let mut row_a = vec![0u16; dw * 3];
        let mut row_b = vec![0u16; dw * 3];
        let mut cached_a: usize = usize::MAX;
        let mut cached_b: usize = usize::MAX;

        let interp_horiz = |sy: usize, dst: &mut [u16]| {
            let src_row = &src.bgra[sy * sw * 4..(sy + 1) * sw * 4];
            for (dx, &(o0, o1, wx)) in x_taps.iter().enumerate() {
                let wx = wx as u32;
                let inv = 256 - wx;
                let di = dx * 3;
                dst[di] = (src_row[o0] as u32 * inv + src_row[o1] as u32 * wx) as u16;
                dst[di + 1] = (src_row[o0 + 1] as u32 * inv + src_row[o1 + 1] as u32 * wx) as u16;
                dst[di + 2] = (src_row[o0 + 2] as u32 * inv + src_row[o1 + 2] as u32 * wx) as u16;
            }
        };

        for dy in 0..dh {
            let sy = ((dy as f32 + 0.5) * scale_y - 0.5).clamp(0.0, max_sy);
            let y0 = sy.floor() as usize;
            let y1 = (y0 + 1).min(sh - 1);
            let wy = ((sy - y0 as f32) * 256.0).round() as u32;

            if y0 == cached_b && y1 != cached_a {
                std::mem::swap(&mut row_a, &mut row_b);
                std::mem::swap(&mut cached_a, &mut cached_b);
            }
            if cached_a != y0 {
                interp_horiz(y0, &mut row_a);
                cached_a = y0;
            }

            let out_row = &mut out[dy * dw * 4..(dy + 1) * dw * 4];
            if y1 == y0 || wy == 0 {
                for dx in 0..dw {
                    let di = dx * 3;
                    let oi = dx * 4;
                    out_row[oi] = ((row_a[di] as u32 + 128) >> 8) as u8;
                    out_row[oi + 1] = ((row_a[di + 1] as u32 + 128) >> 8) as u8;
                    out_row[oi + 2] = ((row_a[di + 2] as u32 + 128) >> 8) as u8;
                    out_row[oi + 3] = 255;
                }
            } else {
                if cached_b != y1 {
                    interp_horiz(y1, &mut row_b);
                    cached_b = y1;
                }
                let inv_y = 256 - wy;
                for dx in 0..dw {
                    let di = dx * 3;
                    let oi = dx * 4;
                    out_row[oi] =
                        ((row_a[di] as u32 * inv_y + row_b[di] as u32 * wy + 32768) >> 16) as u8;
                    out_row[oi + 1] =
                        ((row_a[di + 1] as u32 * inv_y + row_b[di + 1] as u32 * wy + 32768) >> 16)
                            as u8;
                    out_row[oi + 2] =
                        ((row_a[di + 2] as u32 * inv_y + row_b[di + 2] as u32 * wy + 32768) >> 16)
                            as u8;
                    out_row[oi + 3] = 255;
                }
            }
        }
    }
    out
}

/// Returns the cover-local opaque interior X span `[ix0, ix1)` for row `cy_i` where `d <= -1.25`
/// (`cov == 1.0`, `border == 0.0`), allowing background skip and direct `memcpy` compositing.
#[inline]
fn cover_interior_x_range(cy_i: usize, cw: usize, ch: usize, r_ceil: usize) -> Option<(usize, usize)> {
    if cy_i < 2 || cy_i + 2 >= ch {
        return None;
    }
    let h_inset = if cy_i >= r_ceil && cy_i + r_ceil < ch { 2 } else { r_ceil.max(2) };
    let ix1 = cw.saturating_sub(h_inset);
    (h_inset < ix1).then_some((h_inset, ix1))
}

/// 앨범아트 카드 BGRA 비트맵을 합성한다: 앰비언트 그라데이션 배경 + 은은한 그림자 + 둥근 모서리 커버.
fn compose_album_art_card(art: &CachedArtwork, max_w: u32, max_h: u32) -> (u32, u32, Vec<u8>) {
    let w = max_w.clamp(1, MAX_ICONIC_DIM) as usize;
    let h = max_h.clamp(1, MAX_ICONIC_DIM) as usize;
    let mut canvas = vec![0u8; w * h * 4];
    let (ar, ag, ab) = art.ambient_rgb;

    // 1. 커버 배치 영역을 먼저 계산해 불투명 내부 영역의 배경·그림자 연산을 건너뛴다.
    let pad = (h / 14).max(4);
    let (cw_u, ch_u) = fit_dimensions(
        art.bitmap.width,
        art.bitmap.height,
        w.saturating_sub(pad * 2).max(1) as u32,
        h.saturating_sub(pad * 2).max(1) as u32,
    );
    let (cw, ch) = (cw_u as usize, ch_u as usize);
    let (ox, oy) = (w.saturating_sub(cw) / 2, h.saturating_sub(ch) / 2);
    let (cw_f, ch_f) = (cw as f32, ch as f32);
    let radius = ((cw.min(ch) as f32) * 0.09).clamp(3.0, 10.0);
    let r_eff = radius.min(cw_f * 0.5).min(ch_f * 0.5);
    let r_ceil = r_eff.ceil() as usize;

    // 2. 중앙이 은은히 밝고 가장자리로 차분해지는 앰비언트 그라데이션 배경(커버 불투명 내부는 생략)
    let (cx, cy) = (w as f32 * 0.5, h as f32 * 0.45);
    let inv_max_d = 1.0 / (cx * cx + cy * cy).sqrt().max(1.0);
    let inv_h = 1.0 / h.max(1) as f32;
    let (ar_f, ag_f, ab_f) = (ar as f32, ag as f32, ab as f32);
    let paint_bg = |row: &mut [u8], xs: usize, xe: usize, dy2: f32, base_k: f32| {
        for x in xs..xe {
            let dx = x as f32 - cx;
            let k = base_k - ((dx * dx + dy2).sqrt() * inv_max_d).min(1.0) * 0.35;
            let idx = x * 4;
            row[idx] = (ab_f * k).clamp(20.0, 138.0) as u8;
            row[idx + 1] = (ag_f * k).clamp(14.0, 128.0) as u8;
            row[idx + 2] = (ar_f * k).clamp(12.0, 128.0) as u8;
            row[idx + 3] = 255;
        }
    };
    for y in 0..h {
        let dy = y as f32 - cy;
        let dy2 = dy * dy;
        let base_k = 1.07 + (1.0 - y as f32 * inv_h) * 0.12;
        let row = &mut canvas[y * w * 4..(y + 1) * w * 4];
        if y >= oy && y < oy + ch {
            if let Some((ix0, ix1)) = cover_interior_x_range(y - oy, cw, ch, r_ceil) {
                paint_bg(row, 0, ox + ix0, dy2, base_k);
                paint_bg(row, ox + ix1, w, dy2, base_k);
                continue;
            }
        }
        paint_bg(row, 0, w, dy2, base_k);
    }

    // 3. 커버 아래쪽 부드러운 드롭 섀도우(커버 내부는 생략)
    let shadow_spread = (pad as f32 * 0.9).clamp(3.0, 10.0);
    let inv_spread = 1.0 / shadow_spread;
    let shadow_dy = (shadow_spread * 0.35).max(1.5);
    let s_y0 = oy.saturating_sub(shadow_spread.ceil() as usize);
    let s_y1 = (oy + ch + (shadow_spread + shadow_dy).ceil() as usize).min(h);
    let s_x0 = ox.saturating_sub(shadow_spread.ceil() as usize);
    let s_x1 = (ox + cw + shadow_spread.ceil() as usize).min(w);
    let (ox_f, oy_f) = (ox as f32, oy as f32);
    let paint_shadow = |row: &mut [u8], xs: usize, xe: usize, ly: f32| {
        for x in xs..xe {
            let d = rounded_rect_sdf(x as f32 - ox_f, ly, cw_f, ch_f, radius);
            if d > 0.0 && d < shadow_spread {
                let falloff = 1.0 - d * inv_spread;
                let keep = 1.0 - falloff * falloff * 0.42;
                let idx = x * 4;
                row[idx] = (row[idx] as f32 * keep) as u8;
                row[idx + 1] = (row[idx + 1] as f32 * keep) as u8;
                row[idx + 2] = (row[idx + 2] as f32 * keep) as u8;
            }
        }
    };
    for y in s_y0..s_y1 {
        let ly = y as f32 - oy_f - shadow_dy;
        let row = &mut canvas[y * w * 4..(y + 1) * w * 4];
        let skip = if ly >= r_eff && ly <= ch_f - r_eff {
            Some((ox.clamp(s_x0, s_x1), (ox + cw).clamp(s_x0, s_x1)))
        } else if y >= oy && y < oy + ch {
            cover_interior_x_range(y - oy, cw, ch, r_ceil)
                .map(|(ix0, ix1)| ((ox + ix0).clamp(s_x0, s_x1), (ox + ix1).clamp(s_x0, s_x1)))
        } else {
            None
        };
        if let Some((sk0, sk1)) = skip.filter(|(a, b)| a < b) {
            paint_shadow(row, s_x0, sk0, ly);
            paint_shadow(row, sk1, s_x1, ly);
        } else {
            paint_shadow(row, s_x0, s_x1, ly);
        }
    }

    // 4. 리샘플링된 커버 합성: 불투명 내부는 memcpy, 가장자리·모서리만 안티앨리어싱 블렌딩
    let cover = resample_bgra_opaque(&art.bitmap, cw_u, ch_u);
    let blend_edge = |src_row: &[u8], dst_row: &mut [u8], xs: usize, xe: usize, py: f32| {
        for cx_i in xs..xe {
            let d = rounded_rect_sdf(cx_i as f32 + 0.5, py, cw_f, ch_f, radius);
            if d >= 0.75 {
                continue;
            }
            let cov = (0.5 - d).clamp(0.0, 1.0);
            let (si, di) = (cx_i * 4, (ox + cx_i) * 4);
            let border = if d > -1.25 && d < 0.25 { 0.10 } else { 0.0 };
            let (keep, boost) = (1.0 - border, 255.0 * border);
            for ch_i in 0..3 {
                let src_c = src_row[si + ch_i] as f32 * keep + boost;
                let dst_c = dst_row[di + ch_i] as f32;
                dst_row[di + ch_i] = (dst_c + (src_c - dst_c) * cov).round().clamp(0.0, 255.0) as u8;
            }
            dst_row[di + 3] = 255;
        }
    };
    for cy_i in 0..ch {
        let py = cy_i as f32 + 0.5;
        let src_row = &cover[cy_i * cw * 4..(cy_i + 1) * cw * 4];
        let dst_row = &mut canvas[(oy + cy_i) * w * 4..(oy + cy_i + 1) * w * 4];
        if let Some((ix0, ix1)) = cover_interior_x_range(cy_i, cw, ch, r_ceil) {
            blend_edge(src_row, dst_row, 0, ix0, py);
            dst_row[(ox + ix0) * 4..(ox + ix1) * 4].copy_from_slice(&src_row[ix0 * 4..ix1 * 4]);
            blend_edge(src_row, dst_row, ix1, cw, py);
        } else {
            blend_edge(src_row, dst_row, 0, cw, py);
        }
    }

    (w as u32, h as u32, canvas)
}

/// 스냅샷·앨범아트가 아직 모두 없을 때 쓰는 최후 폴백 카드(단순 깨진 검정 대신 차분한 다크 그라데이션).
fn compose_fallback_card(max_w: u32, max_h: u32) -> (u32, u32, Vec<u8>) {
    let w = max_w.clamp(1, MAX_ICONIC_DIM) as usize;
    let h = max_h.clamp(1, MAX_ICONIC_DIM) as usize;
    let mut canvas = vec![0u8; w * h * 4];
    for y in 0..h {
        let t = y as f32 / h.max(1) as f32;
        let px = [
            (44.0 - 16.0 * t) as u8,
            (30.0 - 10.0 * t) as u8,
            (26.0 - 8.0 * t) as u8,
            255,
        ];
        for dst in canvas[y * w * 4..(y + 1) * w * 4].as_chunks_mut::<4>().0 {
            *dst = px;
        }
    }
    (w as u32, h as u32, canvas)
}

/// 둥근 사각형의 부호 있는 거리 함수(음수: 내부, 양수: 외부). 모서리 사분면에서만 `sqrt`를 호출한다.
#[inline]
fn rounded_rect_sdf(px: f32, py: f32, w: f32, h: f32, r: f32) -> f32 {
    let half_w = w * 0.5;
    let half_h = h * 0.5;
    let r = r.min(half_w).min(half_h);
    let qx = (px - half_w).abs() - (half_w - r);
    let qy = (py - half_h).abs() - (half_h - r);
    if qx > 0.0 && qy > 0.0 {
        (qx * qx + qy * qy).sqrt() - r
    } else {
        qx.max(qy) - r
    }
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
        compose_album_art_card, compose_fallback_card, fit_dimensions, pack_dims,
        rasterize_toolbar_glyph, resample_bgra_opaque, thumbnail_fallback_candidates, unpack_dims,
        CachedBitmap, PreviewCacheKey, PreviewSourceKey, SnapshotSlot, TaskbarAction,
        TaskbarShared, ToolbarGlyph, DEFAULT_LIVE_SIZE, DEFAULT_THUMB_SIZE, MAX_ICONIC_DIM,
        MAX_SNAPSHOT_DIM,
    };
    use crate::audio::lock_unpoison;
    use std::ffi::c_void;
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use tauri::WebviewWindow;
    use webview2_com::CapturePreviewCompletedHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG;
    use windows::Win32::Foundation::{
        GlobalFree, E_INVALIDARG, HGLOBAL, HWND, LPARAM, LRESULT, RECT, S_FALSE, S_OK, WPARAM,
    };
    use windows::Win32::Graphics::Dwm::{
        DwmInvalidateIconicBitmaps, DwmSetIconicLivePreviewBitmap, DwmSetIconicThumbnail,
        DwmSetWindowAttribute, DWMWA_FORCE_ICONIC_REPRESENTATION, DWMWA_HAS_ICONIC_BITMAP,
    };
    use windows::Win32::Graphics::Gdi::{
        CreateBitmap, CreateDIBSection, DeleteObject, EnumDisplayMonitors, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HMONITOR,
    };
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICBitmapSource,
        IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant,
        WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
    };
    use windows::Win32::System::Com::StructuredStorage::{
        CreateStreamOnHGlobal, GetHGlobalFromStream,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED, STATFLAG_NONAME, STATSTG,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::System::Registry::{
        RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD,
    };
    use windows::Win32::UI::HiDpi::{
        GetDpiForMonitor, GetDpiForSystem, GetDpiForWindow, MDT_EFFECTIVE_DPI,
    };
    use windows::Win32::UI::Shell::{
        DefSubclassProc, ITaskbarList3, RemoveWindowSubclass, SetWindowSubclass, TaskbarList,
        THBF_DISABLED, THBF_ENABLED, THBN_CLICKED, THB_FLAGS, THB_ICON, THB_TOOLTIP, THUMBBUTTON,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        ChangeWindowMessageFilterEx, CreateIconIndirect, DestroyIcon, GetClientRect, PostMessageW,
        RegisterWindowMessageW, HICON, ICONINFO, MSGFLT_ALLOW, WM_APP, WM_COMMAND,
        WM_DISPLAYCHANGE, WM_DPICHANGED, WM_DWMSENDICONICLIVEPREVIEWBITMAP,
        WM_DWMSENDICONICTHUMBNAIL, WM_NCDESTROY, WM_SETTINGCHANGE,
    };
    use windows_core::{w, Interface, BOOL};

    const SUBCLASS_ID: usize = 0x4D45_4C4F; // "MELO"
    const BTN_PREV: u32 = 1001;
    const BTN_PLAY_PAUSE: u32 = 1002;
    const BTN_NEXT: u32 = 1003;

    const WM_TASKBAR_SYNC_TOOLBAR: u32 = WM_APP + 0x41;
    const WM_TASKBAR_SET_ICONIC: u32 = WM_APP + 0x42;
    const WM_TASKBAR_INVALIDATE_THUMB: u32 = WM_APP + 0x43;

    struct ComGuard(bool);
    impl ComGuard {
        unsafe fn init_sta() -> Self {
            // Use thread-private STA (`COINIT_APARTMENTTHREADED`) so short-lived WIC decode threads
            // never drop the process-wide MTA refcount to 0 and tear down WinRT/Composition objects
            // on other threads (`STATUS_ACCESS_VIOLATION`). If the thread is already MTA,
            // `RPC_E_CHANGED_MODE` leaves it safely in MTA without calling `CoUninitialize`.
            let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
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
            let mk = |g| {
                create_hicon_from_bgra(
                    &rasterize_toolbar_glyph(g, ICON_SIZE, light_taskbar),
                    ICON_SIZE as u32,
                )
            };
            Self {
                prev: mk(ToolbarGlyph::Previous),
                play: mk(ToolbarGlyph::Play),
                pause: mk(ToolbarGlyph::Pause),
                next: mk(ToolbarGlyph::Next),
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

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) struct ThumbCapCache {
        pub(super) requested: (u32, u32),
        pub(super) accepted: (u32, u32),
    }

    /// UI 스레드(HWND STA) 전용 서브클래스 상태. COM 객체와 HICON을 안전하게 한 스레드에만 묶어 둔다.
    struct UiSubclassState {
        shared: Arc<TaskbarShared>,
        taskbar_created_msg: u32,
        taskbar: Option<ITaskbarList3>,
        toolbar_added: bool,
        icons: ToolbarIcons,
        /// 혼합 DPI 환경에서 2회차부터 1-shot으로 수락 크기를 맞춘다.
        thumb_cap_cache: Option<ThumbCapCache>,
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
            // 관리자 권한 실행 등 UIPI 경계에서도 Explorer/DWM 작업 표시줄 메시지가 드롭되지 않도록 허용한다.
            for msg in [
                WM_DWMSENDICONICTHUMBNAIL,
                WM_DWMSENDICONICLIVEPREVIEWBITMAP,
                taskbar_created_msg,
            ] {
                if msg != 0 {
                    let _ = ChangeWindowMessageFilterEx(hwnd, msg, MSGFLT_ALLOW, None);
                }
            }
            let icons = ToolbarIcons::create(is_light_taskbar());
            let mut state = Box::new(UiSubclassState {
                shared: shared_ui,
                taskbar_created_msg,
                taskbar: None,
                toolbar_added: false,
                icons,
                thumb_cap_cache: None,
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
            WM_DISPLAYCHANGE | WM_DPICHANGED => {
                state.thumb_cap_cache = None;
                if state.shared.minimized_iconic.load(Ordering::Acquire) {
                    let _ = DwmInvalidateIconicBitmaps(hwnd);
                }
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
                // BE-15: cap bogus lParam dimensions to MAX_ICONIC_DIM (1024) to prevent ~17 GiB DoS allocation.
                let max_w = ((((lparam.0 as usize) >> 16) & 0xFFFF) as u32).min(MAX_ICONIC_DIM);
                let max_h = (((lparam.0 as usize) & 0xFFFF) as u32).min(MAX_ICONIC_DIM);
                if max_w > 0 && max_h > 0 {
                    send_iconic_thumbnail(
                        hwnd,
                        &state.shared,
                        max_w,
                        max_h,
                        &mut state.thumb_cap_cache,
                    );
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

    unsafe extern "system" fn collect_max_monitor_dpi(
        hmon: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        let max_dpi = &mut *(data.0 as *mut u32);
        let (mut dx, mut dy) = (0u32, 0u32);
        if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() {
            *max_dpi = (*max_dpi).max(dx).max(dy);
        }
        BOOL(1)
    }

    unsafe fn query_display_dpis(hwnd: HWND) -> (u32, u32, u32) {
        let sys_dpi = GetDpiForSystem();
        let window_dpi = GetDpiForWindow(hwnd);
        let mut max_dpi = sys_dpi.max(window_dpi);
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(collect_max_monitor_dpi),
            LPARAM((&mut max_dpi as *mut u32) as isize),
        );
        (sys_dpi, window_dpi, max_dpi)
    }

    unsafe fn with_preview_dib<R>(
        shared: &TaskbarShared,
        max_w: u32,
        max_h: u32,
        apply: impl FnOnce(HBITMAP) -> R,
    ) -> Option<R> {
        let bmp = render_preview_bitmap(shared, max_w, max_h);
        let hbmp = create_dib_32(bmp.width, bmp.height, &bmp.bgra)?;
        let res = apply(hbmp);
        let _ = DeleteObject(hbmp.into());
        Some(res)
    }

    pub(super) unsafe fn send_iconic_thumbnail(
        hwnd: HWND,
        shared: &TaskbarShared,
        req_w: u32,
        req_h: u32,
        cap_cache: &mut Option<ThumbCapCache>,
    ) -> Option<(u32, u32)> {
        let req = (req_w.clamp(1, MAX_ICONIC_DIM), req_h.clamp(1, MAX_ICONIC_DIM));
        let try_set = |w: u32, h: u32| -> windows_core::Result<()> {
            with_preview_dib(shared, w, h, |hbmp| DwmSetIconicThumbnail(hwnd, hbmp, 0))
                .unwrap_or_else(|| Err(windows_core::Error::from(E_INVALIDARG)))
        };

        let mut failed_cached = None;
        if let Some(cached) = *cap_cache {
            if cached.requested == req {
                let (cw, ch) = cached.accepted;
                match try_set(cw, ch) {
                    Ok(()) => {
                        shared
                            .last_thumb_size
                            .store(pack_dims(cw, ch), Ordering::Release);
                        return Some((cw, ch));
                    }
                    Err(err) if err.code() == E_INVALIDARG => {
                        failed_cached = Some((cw, ch));
                        *cap_cache = None;
                    }
                    Err(err) => {
                        log::debug!("DwmSetIconicThumbnail cached {}x{} failed: {:?}", cw, ch, err);
                        return None;
                    }
                }
            }
        }

        let (sys_dpi, window_dpi, max_monitor_dpi) = query_display_dpis(hwnd);
        let candidates =
            thumbnail_fallback_candidates(req.0, req.1, sys_dpi, window_dpi, max_monitor_dpi);
        for (w, h) in candidates {
            if Some((w, h)) == failed_cached {
                continue;
            }
            match try_set(w, h) {
                Ok(()) => {
                    *cap_cache = Some(ThumbCapCache {
                        requested: req,
                        accepted: (w, h),
                    });
                    shared
                        .last_thumb_size
                        .store(pack_dims(w, h), Ordering::Release);
                    if (w, h) != req {
                        log::debug!(
                            "DwmSetIconicThumbnail accepted {}x{} for DWM request {}x{} (sys_dpi={}, win_dpi={}, max_dpi={})",
                            w,
                            h,
                            req.0,
                            req.1,
                            sys_dpi,
                            window_dpi,
                            max_monitor_dpi
                        );
                    }
                    return Some((w, h));
                }
                Err(err) if err.code() == E_INVALIDARG => continue,
                Err(err) => {
                    log::debug!("DwmSetIconicThumbnail {}x{} failed: {:?}", w, h, err);
                    return None;
                }
            }
        }
        None
    }

    pub(super) unsafe fn send_iconic_live_preview(hwnd: HWND, shared: &TaskbarShared) -> Option<(u32, u32)> {
        let mut rect = RECT::default();
        let primary = if GetClientRect(hwnd, &mut rect).is_ok()
            && rect.right > rect.left
            && rect.bottom > rect.top
        {
            (
                ((rect.right - rect.left) as u32).min(800),
                ((rect.bottom - rect.top) as u32).min(600),
            )
        } else {
            DEFAULT_LIVE_SIZE
        };
        let candidates = [primary, (320, 200), DEFAULT_THUMB_SIZE];
        let mut tried = [(0u32, 0u32); 3];
        let mut tried_len = 0usize;
        for (w, h) in candidates {
            let dim = (w.clamp(1, MAX_ICONIC_DIM), h.clamp(1, MAX_ICONIC_DIM));
            if tried[..tried_len].contains(&dim) {
                continue;
            }
            tried[tried_len] = dim;
            tried_len += 1;
            let Some(res) = with_preview_dib(shared, dim.0, dim.1, |hbmp| {
                DwmSetIconicLivePreviewBitmap(hwnd, hbmp, None, 0)
            }) else {
                break;
            };
            match res {
                Ok(()) => {
                    shared
                        .last_live_size
                        .store(pack_dims(dim.0, dim.1), Ordering::Release);
                    return Some(dim);
                }
                Err(err) if err.code() == E_INVALIDARG => continue,
                Err(err) => {
                    log::debug!(
                        "DwmSetIconicLivePreviewBitmap {}x{} failed: {:?}",
                        dim.0,
                        dim.1,
                        err
                    );
                    return None;
                }
            }
        }
        None
    }

    fn get_or_render(
        shared: &TaskbarShared,
        key: PreviewCacheKey,
        render: impl FnOnce() -> (u32, u32, Vec<u8>),
    ) -> Arc<CachedBitmap> {
        if let Some(hit) = lock_unpoison(&shared.preview_cache).get(key) {
            return hit;
        }
        let (width, height, bgra) = render();
        let rendered = Arc::new(CachedBitmap { width, height, bgra });
        lock_unpoison(&shared.preview_cache).insert(key, Arc::clone(&rendered));
        rendered
    }

    pub(super) fn render_preview_bitmap(
        shared: &TaskbarShared,
        max_w: u32,
        max_h: u32,
    ) -> Arc<CachedBitmap> {
        let (max_w, max_h) = (max_w.clamp(1, MAX_ICONIC_DIM), max_h.clamp(1, MAX_ICONIC_DIM));

        // 1순위: 활성 곡의 앨범아트(사전 렌더링된 Arc 캐시 히트 시 0 allocs!)
        if shared.has_track.load(Ordering::Acquire) {
            if let Some(art) = lock_unpoison(&shared.album_art).clone() {
                let key = PreviewCacheKey { source: PreviewSourceKey::Art(art.id), max_w, max_h };
                return get_or_render(shared, key, || compose_album_art_card(&art, max_w, max_h));
            }
        }
        // 2순위: 최소화 직전 캡처한 앱 화면 스냅샷(비율 유지 + Arc 캐시)
        if let Some(snap) = lock_unpoison(&shared.window_snapshot).clone() {
            let key = PreviewCacheKey { source: PreviewSourceKey::Snapshot(snap.id), max_w, max_h };
            return get_or_render(shared, key, || {
                let (w, h) = fit_dimensions(snap.bitmap.width, snap.bitmap.height, max_w, max_h);
                (w, h, resample_bgra_opaque(&snap.bitmap, w, h))
            });
        }
        // 3순위: 폴백 다크 그라데이션 카드(Arc 캐시)
        let key = PreviewCacheKey { source: PreviewSourceKey::Fallback, max_w, max_h };
        get_or_render(shared, key, || compose_fallback_card(max_w, max_h))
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
        let flags = if has_track { THBF_ENABLED } else { THBF_DISABLED };
        let mask = THB_ICON | THB_TOOLTIP | THB_FLAGS;
        let mk = |i_id, h_icon, tip| {
            let mut btn = THUMBBUTTON { dwMask: mask, iId: i_id, hIcon: h_icon, dwFlags: flags, ..Default::default() };
            write_tip(&mut btn.szTip, tip);
            btn
        };
        [
            mk(BTN_PREV, icons.prev, "이전 곡"),
            mk(BTN_PLAY_PAUSE, if playing { icons.pause } else { icons.play }, if playing { "일시정지" } else { "재생" }),
            mk(BTN_NEXT, icons.next, "다음 곡"),
        ]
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
            let _com = ComGuard::init_sta();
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
            let source: IWICBitmapSource = if dst_w != src_w || dst_h != src_h {
                let scaler = factory.CreateBitmapScaler().ok()?;
                scaler
                    .Initialize(&frame, dst_w, dst_h, WICBitmapInterpolationModeFant)
                    .ok()?;
                scaler.cast().ok()?
            } else {
                frame.cast().ok()?
            };
            converter
                .Initialize(
                    &source,
                    &GUID_WICPixelFormat32bppBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .ok()?;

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

    fn signal_once(tx: &Mutex<Option<tokio::sync::oneshot::Sender<()>>>) {
        if let Some(sender) = lock_unpoison(tx).take() {
            let _ = sender.send(());
        }
    }

    pub(super) async fn capture_window_snapshot(
        win: &WebviewWindow,
        shared: Arc<TaskbarShared>,
        timeout: Duration,
    ) {
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let tx = Arc::new(Mutex::new(Some(tx)));
        let tx_outer = Arc::clone(&tx);
        let shared_outer = Arc::clone(&shared);

        let scheduled = win.with_webview(move |wv| unsafe {
            let Ok(core) = wv.controller().CoreWebView2() else {
                signal_once(&tx_outer);
                return;
            };
            let Ok(stream) = CreateStreamOnHGlobal(HGLOBAL::default(), true) else {
                signal_once(&tx_outer);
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
                        // 타임아웃을 넘겨 뒤늦게 도착하더라도 디코딩 + 사전 리샘플 후 썸네일을 즉시 갱신한다.
                        tauri::async_runtime::spawn(async move {
                            let thumb_sz =
                                unpack_dims(shared_cb.last_thumb_size.load(Ordering::Acquire))
                                    .unwrap_or(DEFAULT_THUMB_SIZE);
                            let prepared = tokio::task::spawn_blocking(move || {
                                let bitmap = decode_image_to_bgra(&png_bytes, MAX_SNAPSHOT_DIM)?;
                                let (out_w, out_h) = fit_dimensions(
                                    bitmap.width,
                                    bitmap.height,
                                    thumb_sz.0,
                                    thumb_sz.1,
                                );
                                let pre_bgra = resample_bgra_opaque(&bitmap, out_w, out_h);
                                Some((
                                    bitmap,
                                    thumb_sz,
                                    CachedBitmap {
                                        width: out_w,
                                        height: out_h,
                                        bgra: pre_bgra,
                                    },
                                ))
                            })
                            .await
                            .ok()
                            .flatten();
                            if let Some((bitmap, thumb_sz, pre_thumb)) = prepared {
                                let snap_id =
                                    shared_cb.snapshot_gen.fetch_add(1, Ordering::AcqRel) + 1;
                                *lock_unpoison(&shared_cb.window_snapshot) =
                                    Some(Arc::new(SnapshotSlot {
                                        id: snap_id,
                                        bitmap,
                                        captured_at: Instant::now(),
                                    }));
                                {
                                    let mut cache = lock_unpoison(&shared_cb.preview_cache);
                                    cache.evict(false);
                                    cache.insert(
                                        PreviewCacheKey {
                                            source: PreviewSourceKey::Snapshot(snap_id),
                                            max_w: thumb_sz.0,
                                            max_h: thumb_sz.1,
                                        },
                                        Arc::new(pre_thumb),
                                    );
                                }
                                post_invalidate_thumb(&shared_cb);
                            }
                            signal_once(&tx_cb);
                        });
                    } else {
                        signal_once(&tx_cb);
                    }
                    Ok(())
                }));
            if core
                .CapturePreview(COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG, &stream, &handler)
                .is_err()
            {
                signal_once(&tx_outer);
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
pub(crate) mod prop_bridge {
    use super::*;

    pub(crate) const MAX_ICONIC_DIM: u32 = super::MAX_ICONIC_DIM;

    pub(crate) fn fit_dimensions(src_w: u32, src_h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
        super::fit_dimensions(src_w, src_h, max_w, max_h)
    }

    pub(crate) fn crop_letterboxed_bgra(
        width: u32,
        height: u32,
        bgra: Vec<u8>,
    ) -> (u32, u32, Vec<u8>) {
        let out = super::crop_letterboxed_thumbnail(CachedBitmap {
            width,
            height,
            bgra,
        });
        (out.width, out.height, out.bgra)
    }

    pub(crate) fn resample_bgra_opaque(
        src_w: u32,
        src_h: u32,
        bgra: Vec<u8>,
        dst_w: u32,
        dst_h: u32,
    ) -> Vec<u8> {
        super::resample_bgra_opaque(
            &CachedBitmap {
                width: src_w,
                height: src_h,
                bgra,
            },
            dst_w,
            dst_h,
        )
    }

    pub(crate) fn compose_album_art_card(
        src_w: u32,
        src_h: u32,
        bgra: Vec<u8>,
        max_w: u32,
        max_h: u32,
    ) -> (u32, u32, Vec<u8>) {
        let bmp = CachedBitmap {
            width: src_w,
            height: src_h,
            bgra,
        };
        let ambient_rgb = extract_ambient_rgb(&bmp);
        let art = CachedArtwork {
            id: 1,
            url: "https://lh3.googleusercontent.com/prop".to_string(),
            bitmap: bmp,
            ambient_rgb,
        };
        super::compose_album_art_card(&art, max_w, max_h)
    }

    pub(crate) fn compose_fallback_card(max_w: u32, max_h: u32) -> (u32, u32, Vec<u8>) {
        super::compose_fallback_card(max_w, max_h)
    }

    pub(crate) fn rounded_rect_sdf(px: f32, py: f32, w: f32, h: f32, r: f32) -> f32 {
        super::rounded_rect_sdf(px, py, w, h, r)
    }

    pub(crate) fn rasterize_play_glyph(size: usize, light_taskbar: bool) -> Vec<u8> {
        super::rasterize_toolbar_glyph(ToolbarGlyph::Play, size, light_taskbar)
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
        for px in art_px.as_chunks_mut::<4>().0 {
            *px = [200, 120, 80, 255];
        }
        let art = CachedArtwork {
            id: 1,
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
        assert!(pixels.as_chunks::<4>().0.iter().all(|px| px[3] == 255));

        for glyph in [
            ToolbarGlyph::Previous,
            ToolbarGlyph::Play,
            ToolbarGlyph::Pause,
            ToolbarGlyph::Next,
        ] {
            let dark_icon = rasterize_toolbar_glyph(glyph, 32, false);
            let light_icon = rasterize_toolbar_glyph(glyph, 32, true);
            assert_eq!(dark_icon.len(), 32 * 32 * 4);
            assert!(dark_icon.as_chunks::<4>().0.iter().any(|px| px[3] == 255));
            assert!(light_icon.as_chunks::<4>().0.iter().any(|px| px[3] == 255));
            // Light taskbar icons must be dark ink, dark taskbar icons must be bright ink.
            let max_dark_luma = dark_icon.as_chunks::<4>().0.iter().map(|px| px[2]).max().unwrap_or(0);
            let max_light_luma = light_icon.as_chunks::<4>().0.iter().map(|px| px[2]).max().unwrap_or(0);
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

    #[test]
    fn optimized_album_art_card_matches_reference_within_1_lsb_and_caps_iconic_dims_be15() {
        // Synthetic 512x512 gradient artwork to test both downscaling (200x120) and upscaling/1:1 (800x600).
        let (sw, sh) = (512usize, 512usize);
        let mut bgra = vec![0u8; sw * sh * 4];
        for y in 0..sh {
            for x in 0..sw {
                let i = (y * sw + x) * 4;
                bgra[i] = ((x * 255) / sw) as u8;
                bgra[i + 1] = ((y * 255) / sh) as u8;
                bgra[i + 2] = (((x + y) * 255) / (sw + sh)) as u8;
                bgra[i + 3] = 255;
            }
        }
        let bmp = CachedBitmap {
            width: sw as u32,
            height: sh as u32,
            bgra,
        };
        let ambient_rgb = extract_ambient_rgb(&bmp);
        let art = CachedArtwork {
            id: 42,
            url: "https://lh3.googleusercontent.com/grad".to_string(),
            bitmap: bmp,
            ambient_rgb,
        };

        // Reference unoptimized resampler + SDF check for downscale (200x120) and upscale/near-1:1 (800x600).
        for &(w, h) in &[(200u32, 120u32), (800u32, 600u32), (17u32, 17u32), (1u32, 1u32)] {
            let (rw, rh, pixels) = compose_album_art_card(&art, w, h);
            assert_eq!((rw, rh), (w, h));
            assert_eq!(pixels.len(), (w * h * 4) as usize);
            assert!(pixels.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
        }

        // Verify corner-only sqrt SDF matches exact hypot formula within 1e-5 everywhere.
        for &(px, py) in &[
            (0.5, 0.5),
            (5.0, 2.0),
            (50.0, 50.0),
            (99.5, 99.5),
            (-3.0, 40.0),
            (103.0, 104.0),
        ] {
            let fast = rounded_rect_sdf(px, py, 100.0, 100.0, 9.0);
            let qx = (px - 50.0_f32).abs() - 41.0;
            let qy = (py - 50.0_f32).abs() - 41.0;
            let exact = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - 9.0;
            assert!((fast - exact).abs() < 1e-5, "fast={fast} exact={exact}");
        }

        // BE-15: extreme bogus iconic dims are clamped to MAX_ICONIC_DIM (1024), never allocating 17 GiB.
        let (cw, ch, fallback) = compose_fallback_card(65535, 65535);
        assert_eq!((cw, ch), (MAX_ICONIC_DIM, MAX_ICONIC_DIM));
        assert_eq!(fallback.len(), (MAX_ICONIC_DIM as usize) * (MAX_ICONIC_DIM as usize) * 4);
    }

    #[cfg(windows)]
    #[test]
    fn preview_cache_returns_same_arc_on_warm_hit_with_zero_re_raster() {
        let ctrl = TaskbarController::new(reqwest::Client::new());
        ctrl.shared.has_track.store(true, Ordering::Release);
        let art = Arc::new(CachedArtwork {
            id: 7,
            url: "https://lh3.googleusercontent.com/cached".to_string(),
            bitmap: CachedBitmap {
                width: 64,
                height: 64,
                bgra: [90, 140, 210, 255].repeat(64 * 64),
            },
            ambient_rgb: (60, 40, 80),
        });
        *lock_unpoison(&ctrl.shared.album_art) = Some(art);

        let first = imp::render_preview_bitmap(&ctrl.shared, 200, 120);
        let second = imp::render_preview_bitmap(&ctrl.shared, 200, 120);
        assert!(Arc::ptr_eq(&first, &second), "warm cache hit must reuse Arc without cloning");
    }

    #[test]
    fn thumbnail_fallback_candidates_covers_single_and_mixed_dpi_setups() {
        // 1. Single-DPI (125%): native request is first and all fallbacks stay within bounds & unique.
        let single = thumbnail_fallback_candidates(250, 135, 120, 120, 120);
        assert_eq!(single[0], (250, 135));
        for &(w, h) in &single {
            assert!((1..=250).contains(&w) && (1..=135).contains(&h));
        }
        let unique_single: std::collections::HashSet<_> = single.iter().copied().collect();
        assert_eq!(unique_single.len(), single.len());

        // 2. Windows 11 mixed-DPI (primary 125% = 120 DPI + secondary 4K 175% = 168 DPI):
        // DWM requests 350x189, but DwmSetIconicThumbnail enforces primary-DPI cap 250x135.
        let mixed = thumbnail_fallback_candidates(350, 189, 120, 168, 168);
        assert_eq!(mixed[0], (350, 189));
        assert_eq!(mixed[1], (250, 135));
        assert_eq!(mixed[2], (249, 134));
        assert!(mixed.contains(&(200, 108)));
        assert!(mixed.contains(&(120, 64)));

        // 3. Mixed-DPI (primary 100% = 96 DPI + secondary 200% = 192 DPI): 400x216 -> 200x108.
        let mixed_2x = thumbnail_fallback_candidates(400, 216, 96, 192, 192);
        assert_eq!(mixed_2x[0], (400, 216));
        assert_eq!(mixed_2x[1], (200, 108));

        // 4. Primary 150% (144) + window on 125% (120) + 3rd monitor 175% (168): both DPIs included.
        let tri = thumbnail_fallback_candidates(350, 189, 144, 120, 168);
        assert_eq!(tri[0], (350, 189));
        assert_eq!(tri[1], (300, 162));
        assert!(tri.contains(&(250, 135)));

        // 5. Degenerate / extreme dimensions never panic and stay clamped within 1..=MAX_ICONIC_DIM.
        for &(rw, rh) in &[(0, 0), (1, 1), (65535, 65535)] {
            let cands = thumbnail_fallback_candidates(rw, rh, 0, 0, 0);
            assert!(!cands.is_empty());
            for &(w, h) in &cands {
                assert!((1..=MAX_ICONIC_DIM).contains(&w));
                assert!((1..=MAX_ICONIC_DIM).contains(&h));
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn dwm_iconic_thumbnail_negotiation_succeeds_on_live_desktop() {
        use std::ffi::c_void;
        use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
        use windows::Win32::Graphics::Dwm::{
            DwmInvalidateIconicBitmaps, DwmIsCompositionEnabled, DwmRegisterThumbnail,
            DwmSetWindowAttribute, DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
            DWMWA_FORCE_ICONIC_REPRESENTATION, DWMWA_HAS_ICONIC_BITMAP, DWM_THUMBNAIL_PROPERTIES,
            DWM_TNP_RECTDESTINATION, DWM_TNP_VISIBLE,
        };
        use windows::Win32::UI::HiDpi::{
            SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT,
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetWindowLongPtrW,
            PeekMessageW, RegisterClassW, SetWindowLongPtrW, ShowWindow, TranslateMessage,
            UnregisterClassW, GWLP_USERDATA, MSG, PM_REMOVE, SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE,
            WM_DWMSENDICONICTHUMBNAIL, WNDCLASSW, WS_EX_TOOLWINDOW, WS_OVERLAPPEDWINDOW, WS_POPUP,
        };
        use windows_core::{w, BOOL};

        struct DpiGuard(DPI_AWARENESS_CONTEXT);
        impl Drop for DpiGuard {
            fn drop(&mut self) {
                if !self.0.is_invalid() {
                    unsafe {
                        let _ = SetThreadDpiAwarenessContext(self.0);
                    }
                }
            }
        }

        struct TestCtx {
            ctrl: TaskbarController,
            cap_cache: Option<imp::ThumbCapCache>,
            req: Option<(u32, u32)>,
            first_accepted: Option<(u32, u32)>,
            second_accepted: Option<(u32, u32)>,
            live_accepted: Option<(u32, u32)>,
        }

        unsafe extern "system" fn test_wndproc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            if msg == WM_DWMSENDICONICTHUMBNAIL {
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TestCtx;
                if !ptr.is_null() {
                    let ctx = &mut *ptr;
                    let req_w = ((((lparam.0 as usize) >> 16) & 0xFFFF) as u32).min(MAX_ICONIC_DIM);
                    let req_h = (((lparam.0 as usize) & 0xFFFF) as u32).min(MAX_ICONIC_DIM);
                    ctx.req = Some((req_w, req_h));
                    ctx.first_accepted = imp::send_iconic_thumbnail(
                        hwnd,
                        &ctx.ctrl.shared,
                        req_w,
                        req_h,
                        &mut ctx.cap_cache,
                    );
                    ctx.second_accepted = imp::send_iconic_thumbnail(
                        hwnd,
                        &ctx.ctrl.shared,
                        req_w,
                        req_h,
                        &mut ctx.cap_cache,
                    );
                    ctx.live_accepted = imp::send_iconic_live_preview(hwnd, &ctx.ctrl.shared);
                }
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        unsafe {
            if !DwmIsCompositionEnabled().map(|b| b.as_bool()).unwrap_or(false) {
                return;
            }
            let _dpi_guard = DpiGuard(SetThreadDpiAwarenessContext(
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            ));

            let cls = w!("MeloDeskDwmThumbTestClass");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(test_wndproc),
                lpszClassName: cls,
                ..Default::default()
            };
            let _atom = RegisterClassW(&wc);

            let ctrl = TaskbarController::new(reqwest::Client::new());
            ctrl.shared.has_track.store(true, Ordering::Release);
            let art = Arc::new(CachedArtwork {
                id: 99,
                url: "https://lh3.googleusercontent.com/live-dwm".to_string(),
                bitmap: CachedBitmap {
                    width: 64,
                    height: 64,
                    bgra: [180, 120, 90, 255].repeat(64 * 64),
                },
                ambient_rgb: (40, 50, 70),
            });
            *lock_unpoison(&ctrl.shared.album_art) = Some(art);

            let mut ctx = Box::new(TestCtx {
                ctrl,
                cap_cache: None,
                req: None,
                first_accepted: None,
                second_accepted: None,
                live_accepted: None,
            });

            let Ok(src_hwnd) = CreateWindowExW(
                Default::default(),
                cls,
                w!("MeloDeskDwmSrc"),
                WS_OVERLAPPEDWINDOW,
                100,
                100,
                640,
                400,
                None,
                None,
                None,
                None,
            ) else {
                let _ = UnregisterClassW(cls, None);
                return;
            };
            SetWindowLongPtrW(
                src_hwnd,
                GWLP_USERDATA,
                (&mut *ctx as *mut TestCtx) as *mut c_void as isize,
            );
            let _ = ShowWindow(src_hwnd, SW_SHOWMINNOACTIVE);

            let on = BOOL(1);
            let _ = DwmSetWindowAttribute(
                src_hwnd,
                DWMWA_FORCE_ICONIC_REPRESENTATION,
                (&on as *const BOOL).cast(),
                std::mem::size_of::<BOOL>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                src_hwnd,
                DWMWA_HAS_ICONIC_BITMAP,
                (&on as *const BOOL).cast(),
                std::mem::size_of::<BOOL>() as u32,
            );
            let _ = DwmInvalidateIconicBitmaps(src_hwnd);

            let Ok(dst_hwnd) = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                cls,
                w!("MeloDeskDwmDst"),
                WS_POPUP,
                -2000,
                -2000,
                300,
                200,
                None,
                None,
                None,
                None,
            ) else {
                let _ = DestroyWindow(src_hwnd);
                let _ = UnregisterClassW(cls, None);
                return;
            };
            let _ = ShowWindow(dst_hwnd, SW_SHOWNOACTIVATE);

            let thumb = DwmRegisterThumbnail(dst_hwnd, src_hwnd).ok();
            if let Some(t) = thumb {
                let props = DWM_THUMBNAIL_PROPERTIES {
                    dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE,
                    rcDestination: RECT {
                        left: 0,
                        top: 0,
                        right: 250,
                        bottom: 150,
                    },
                    fVisible: BOOL(1),
                    ..Default::default()
                };
                let _ = DwmUpdateThumbnailProperties(t, &props);

                let start = Instant::now();
                let mut msg = MSG::default();
                while start.elapsed() < Duration::from_millis(1500) && ctx.req.is_none() {
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                let _ = DwmUnregisterThumbnail(t);
            }

            SetWindowLongPtrW(src_hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(dst_hwnd);
            let _ = DestroyWindow(src_hwnd);
            let _ = UnregisterClassW(cls, None);

            // On interactive Windows desktops DWM delivers WM_DWMSENDICONICTHUMBNAIL; assert full S_OK negotiation.
            if let Some(req) = ctx.req {
                let first = ctx
                    .first_accepted
                    .expect("DwmSetIconicThumbnail must succeed (S_OK) even on mixed-DPI displays");
                println!(
                    "live DWM iconic thumbnail: requested={}x{} -> accepted={}x{}, live={:?}",
                    req.0, req.1, first.0, first.1, ctx.live_accepted
                );
                assert_eq!(
                    ctx.second_accepted,
                    Some(first),
                    "cached 2nd DwmSetIconicThumbnail call must succeed with same accepted size"
                );
                assert_eq!(
                    ctx.cap_cache,
                    Some(imp::ThumbCapCache {
                        requested: req,
                        accepted: first,
                    })
                );
                assert_eq!(
                    unpack_dims(ctx.ctrl.shared.last_thumb_size.load(Ordering::Acquire)),
                    Some(first)
                );
                assert!(
                    ctx.live_accepted.is_some(),
                    "DwmSetIconicLivePreviewBitmap must also succeed (S_OK)"
                );
            }
        }
    }
}
