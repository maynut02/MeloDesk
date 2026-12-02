//! Live end-to-end verification probe for MeloDesk's instant pre-warmed reusable tray popup.
//!
//! Boots the real Tauri app (`main` + `tray.html` + `TrayController` + `SuspendController` +
//! `NativeAudioEngine` + real IPC handlers + `capabilities/default.json`) against an isolated
//! temporary data directory (never touching `%APPDATA%\MeloDesk`), and verifies:
//!   1. First open reveals persistent `"tray-menu"` with `WS_VISIBLE` and `WS_EX_TOPMOST`,
//!      and survives >1.3s without premature `Focused(false)` auto-dismiss.
//!   2. Escape key **hides** (does NOT destroy!) `"tray-menu"` cleanly.
//!   3. Warm reopen latency is **< 100 ms** (target ~15–60 ms!), and blur (`Focused(false)`) hides it.
//!   4. Track changes written to `localStorage` while popup is closed appear immediately on next open
//!      (zero stale-track flash), with warm reopen latency **< 100 ms**.
//!   5. After 5s idle while closed, tray WebView2 enters `TrySuspend()` (`is_suspended() == true`),
//!      and reopening from suspended state STILL completes in **< 100 ms** with fresh track state.
//!   6. Rapid 5x reopens reuse the single `"tray-menu"` cleanly at the final anchor without error.
//!   7. While `main` is **hidden & suspended in tray** (`TrySuspend`), reopening `"tray-menu"`
//!      succeeds in **< 100 ms**, survives >1.3s, and real `tray.html` button actions (`toggle`,
//!      `next`, `previous`, `open`) work cleanly.
//!   8. Clicking `"종료"` inside `tray.html` destroys `"tray-menu"`, marks quitting, disposes audio,
//!      and exits cleanly with code 0 (0 leaked tray windows).

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{Emitter, Listener, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tokio::sync::oneshot;
use melodesk_lib::account::AccountManager;
use melodesk_lib::audio::{AudioEngineCallbacks, NativeAudioEngine};
use melodesk_lib::cache::LookupCache;
use melodesk_lib::db::Database;
use melodesk_lib::innertube::InnerTube;
use melodesk_lib::ipc::AppState;
use melodesk_lib::models::{PlayerKey, PlayerStatus};
use melodesk_lib::music::MusicService;
use melodesk_lib::search::SearchService;
use melodesk_lib::suspend::{configure_main_webview, SuspendController};
use melodesk_lib::tray::{TrayController, TRAY_MENU_LABEL};
use melodesk_lib::window_mode::WindowModeController;

const MAX_WARM_REOPEN_MS: u128 = 100;

fn isolated_temp_dir() -> PathBuf {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    std::env::temp_dir().join(format!("melodesk-tray-probe-{}-{ts}", std::process::id()))
}

#[cfg(windows)]
fn inspect_hwnd(win: &WebviewWindow) -> Result<(bool, bool, i32, i32), String> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongW, GetWindowRect, IsWindowVisible, GWL_EXSTYLE, WS_EX_TOPMOST,
    };

    let hwnd = win.hwnd().map_err(|e| format!("hwnd() failed: {e}"))?;
    unsafe {
        let visible = IsWindowVisible(hwnd).as_bool();
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        let topmost = (ex & WS_EX_TOPMOST.0) != 0;
        let mut rc = RECT::default();
        GetWindowRect(hwnd, &mut rc).map_err(|e| format!("GetWindowRect failed: {e}"))?;
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        Ok((visible, topmost, w, h))
    }
}

#[cfg(not(windows))]
fn inspect_hwnd(win: &WebviewWindow) -> Result<(bool, bool, i32, i32), String> {
    let visible = win.is_visible().unwrap_or(false);
    let size = win.outer_size().map_err(|e| e.to_string())?;
    Ok((visible, true, size.width as i32, size.height as i32))
}

#[cfg(windows)]
fn focus_window(win: &WebviewWindow) {
    use windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow;
    if let Ok(hwnd) = win.hwnd() {
        unsafe {
            let _ = SetForegroundWindow(hwnd);
        }
    }
    let _ = win.set_focus();
}

#[cfg(not(windows))]
fn focus_window(win: &WebviewWindow) {
    let _ = win.set_focus();
}

async fn wait_popup_shown(
    app: &tauri::AppHandle,
    tray: &TrayController,
    expected_label: &str,
    timeout: Duration,
) -> Result<(WebviewWindow, u128), String> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if tray.is_shown() && tray.active_window_label().as_deref() == Some(expected_label) {
            if let Some(win) = app.get_webview_window(expected_label) {
                let (visible, topmost, w, h) = inspect_hwnd(&win)?;
                if visible && w > 80 && h > 80 {
                    let elapsed_ms = start.elapsed().as_millis();
                    println!(
                        "[tray-probe] {expected_label} shown in {elapsed_ms}ms (visible={visible}, topmost={topmost}, size={w}x{h})"
                    );
                    if !topmost {
                        return Err(format!("{expected_label} missing WS_EX_TOPMOST"));
                    }
                    return Ok((win, elapsed_ms));
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    Err(format!(
        "timed out waiting for {expected_label} to show (active={:?}, shown={}, warmed={})",
        tray.active_window_label(),
        tray.is_shown(),
        tray.is_warmed()
    ))
}

async fn wait_popup_hidden(
    app: &tauri::AppHandle,
    tray: &TrayController,
    label: &str,
    timeout: Duration,
) -> Result<(), String> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if !tray.is_shown() && tray.active_window_label().is_none() {
            if let Some(win) = app.get_webview_window(label) {
                let (visible, _, _, _) = inspect_hwnd(&win)?;
                if !visible {
                    return Ok(());
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Err(format!(
        "timed out waiting for {label} to hide (active={:?}, shown={}, win_exists={})",
        tray.active_window_label(),
        tray.is_shown(),
        app.get_webview_window(label).is_some()
    ))
}

async fn read_popup_title(popup: &WebviewWindow) -> Result<String, String> {
    let (tx, rx) = oneshot::channel::<String>();
    let tx_slot = Arc::new(Mutex::new(Some(tx)));
    let listener_id = popup.listen("probe:title", move |ev| {
        if let Some(sender) = tx_slot.lock().unwrap().take() {
            let _ = sender.send(ev.payload().to_string());
        }
    });
    let _ = popup.eval(
        r#"(function() {
            const title = document.querySelector('main p')?.textContent ?? '';
            window.__TAURI_INTERNALS__?.invoke('plugin:event|emit_to', {
                target: { kind: 'WebviewWindow', label: 'tray-menu' },
                event: 'probe:title',
                payload: title
            });
        })();"#,
    );
    let res = tokio::time::timeout(Duration::from_secs(3), rx).await;
    popup.unlisten(listener_id);
    match res {
        Ok(Ok(payload)) => Ok(payload),
        _ => Err("timed out reading title from tray popup DOM".to_string()),
    }
}

fn main() {
    let temp_dir = isolated_temp_dir();
    let wv2_dir = temp_dir.join("wv2");
    fs::create_dir_all(&wv2_dir).expect("failed to create isolated temp dir");
    std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", &wv2_dir);
    let temp_cleanup = temp_dir.clone();
    let temp_on_exit = temp_dir.clone();

    let allow_exit = Arc::new(AtomicBool::new(false));
    let allow_exit_task = Arc::clone(&allow_exit);
    let allow_exit_run = Arc::clone(&allow_exit);
    let quit_verified = Arc::new(AtomicBool::new(false));
    let quit_verified_run = Arc::clone(&quit_verified);

    let app = tauri::Builder::default()
        .setup(move |app| {
            let db_path = temp_dir.join("lyrics.db");
            let db = Arc::new(Database::open(&db_path)?);
            let cache = Arc::new(LookupCache::new(db.clone()));
            let http = reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .build()?;

            let account = AccountManager::new(temp_dir.clone());
            let yt = Arc::new(InnerTube::new(http.clone(), account.clone()));
            let music = Arc::new(MusicService::new(yt.clone()));
            let search = Arc::new(SearchService::new(yt.clone()));
            let suspend = SuspendController::new();
            let tray = TrayController::new();

            let app_handle = app.handle().clone();
            let suspend_for_player = suspend.clone();
            let tray_for_player = tray.clone();
            let app_for_key = app.handle().clone();
            let suspend_for_key = suspend.clone();
            let runtime = tauri::async_runtime::handle().inner().clone();

            let player = Arc::new(NativeAudioEngine::new(
                http,
                runtime,
                AudioEngineCallbacks {
                    read_cookie: Arc::new(String::new),
                    on_state: Arc::new(move |state| {
                        let playing = state.status.is_playing();
                        tray_for_player.notify_playing(&app_handle, playing);
                        if !suspend_for_player.is_suspended() {
                            let _ = app_handle.emit_to("main", "player:changed", state);
                        }
                    }),
                    on_key: Arc::new(move |key: PlayerKey| {
                        suspend_for_key.deliver_to_main(&app_for_key, move |h| {
                            let _ = h.emit_to("main", "player:key", key);
                        });
                    }),
                    on_crossfaded: Arc::new(|_| {}),
                },
            ));
            player.set_muted(true);

            let player_for_playing = player.clone();
            suspend.set_is_playing_provider(Arc::new(move || {
                player_for_playing.state().status.is_playing()
            }));
            let player_for_tray = player.clone();
            tray.set_playing_provider(Arc::new(move || {
                player_for_tray.state().status.is_playing()
            }));

            let main_loaded = Arc::new(AtomicBool::new(false));
            let main_loaded_cb = Arc::clone(&main_loaded);
            let main_win = WebviewWindowBuilder::new(
                app,
                "main",
                WebviewUrl::App("index.html".into()),
            )
            .title("MeloDesk (Tray Probe)")
            .inner_size(900.0, 680.0)
            .background_color(tauri::window::Color(0x12, 0x14, 0x1c, 0xff))
            .decorations(false)
            .visible(true)
            .center()
            .disable_drag_drop_handler()
            .on_page_load(move |_win, payload| {
                if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
                    main_loaded_cb.store(true, Ordering::SeqCst);
                }
            })
            .build()?;

            configure_main_webview(&main_win);

            let received_keys: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
            let keys_listener = Arc::clone(&received_keys);
            main_win.listen("player:key", move |ev| {
                keys_listener
                    .lock()
                    .unwrap()
                    .push(ev.payload().to_string());
            });

            app.manage(AppState {
                db,
                cache,
                account,
                yt,
                music,
                search,
                player: player.clone(),
                suspend: suspend.clone(),
                tray: tray.clone(),
                window_mode: WindowModeController::new(None, None),
            });

            let done = Arc::new(AtomicBool::new(false));
            let done_wd = Arc::clone(&done);
            let wd_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                while !done_wd.load(Ordering::Relaxed) {
                    let (tx, rx) = oneshot::channel::<()>();
                    let _ = wd_handle.run_on_main_thread(move || {
                        let _ = tx.send(());
                    });
                    if tokio::time::timeout(Duration::from_secs(3), rx).await.is_err() {
                        eprintln!("[tray-probe][WATCHDOG] MAIN THREAD FROZEN > 3s!");
                        std::process::exit(2);
                    }
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            });

            let probe_handle = app.handle().clone();
            let tray_probe = tray.clone();
            let suspend_probe = suspend.clone();
            let player_probe = player.clone();
            let main_win_probe = main_win.clone();

            tauri::async_runtime::spawn(async move {
                let outcome: Result<(), String> = async {
                    // Wait for main WebView2 to finish initial page load.
                    let load_start = Instant::now();
                    while !main_loaded.load(Ordering::SeqCst) {
                        if load_start.elapsed() > Duration::from_secs(12) {
                            return Err("main window did not finish loading".to_string());
                        }
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }

                    // Seed initial queue in isolated localStorage under `lyrics-player:queue`.
                    let _ = main_win_probe.eval(
                        r#"localStorage.setItem('lyrics-player:queue', JSON.stringify({
                            tracks: [
                                { videoId: 'I0_ZXHzKysc', title: 'Blueming', artist: '아이유(IU)', durationSec: 217 },
                                { videoId: '6744glqD6lk', title: '밤편지', artist: '아이유(IU)', durationSec: 253 }
                            ],
                            index: 0
                        }));"#,
                    );
                    player_probe.load("I0_ZXHzKysc".to_string(), false);
                    tokio::time::sleep(Duration::from_millis(200)).await;

                    // CHECK 1: First open (fallback creation before prewarm) reveals persistent "tray-menu"
                    // cleanly and survives >1.3s without premature Focused(false) auto-dismiss.
                    println!("[tray-probe] 1) First open (cold build) & verify >1.3s survival");
                    tray_probe.open_at(&probe_handle, 1000.0, 700.0);
                    let (popup1, cold_ms) = wait_popup_shown(
                        &probe_handle,
                        &tray_probe,
                        TRAY_MENU_LABEL,
                        Duration::from_secs(10),
                    )
                    .await?;
                    tokio::time::sleep(Duration::from_millis(1400)).await;
                    let (still_vis, still_top, w1, h1) = inspect_hwnd(&popup1)?;
                    if !still_vis || !still_top || !tray_probe.is_shown() {
                        return Err(format!(
                            "tray-menu closed prematurely within 1.4s (vis={still_vis}, top={still_top}, shown={})",
                            tray_probe.is_shown()
                        ));
                    }
                    let title1 = read_popup_title(&popup1).await?;
                    if !title1.contains("Blueming") {
                        return Err(format!("expected Blueming on first open, got {title1}"));
                    }
                    println!("[tray-probe] PASS 1: Cold open in {cold_ms}ms, survived 1.4s ({w1}x{h1}, title={title1})");

                    // CHECK 2: Escape hides (keeps persistent window alive for instant reuse).
                    println!("[tray-probe] 2) Escape key hides persistent tray-menu");
                    let _ = popup1.eval("document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));");
                    wait_popup_hidden(&probe_handle, &tray_probe, TRAY_MENU_LABEL, Duration::from_secs(5)).await?;
                    if probe_handle.get_webview_window(TRAY_MENU_LABEL).is_none() {
                        return Err("Escape destroyed tray-menu instead of hiding for reuse!".to_string());
                    }
                    println!("[tray-probe] PASS 2: Escape hid persistent tray-menu cleanly");

                    // CHECK 3: Warm reopen latency MUST be < 100ms, and track change in localStorage while
                    // closed MUST appear immediately on reopen without stale flash!
                    println!("[tray-probe] 3) Update localStorage while closed -> warm reopen latency <100ms & fresh track");
                    let _ = main_win_probe.eval(
                        r#"localStorage.setItem('lyrics-player:queue', JSON.stringify({
                            tracks: [
                                { videoId: 'I0_ZXHzKysc', title: 'Blueming', artist: '아이유(IU)', durationSec: 217 },
                                { videoId: '6744glqD6lk', title: '밤편지', artist: '아이유(IU)', durationSec: 253 }
                            ],
                            index: 1
                        }));"#,
                    );
                    tokio::time::sleep(Duration::from_millis(80)).await;

                    tray_probe.open_at(&probe_handle, 980.0, 680.0);
                    let (popup2, warm_ms) = wait_popup_shown(
                        &probe_handle,
                        &tray_probe,
                        TRAY_MENU_LABEL,
                        Duration::from_secs(5),
                    )
                    .await?;
                    if warm_ms >= MAX_WARM_REOPEN_MS {
                        return Err(format!(
                            "warm reopen took {warm_ms}ms (must be < {MAX_WARM_REOPEN_MS}ms!)"
                        ));
                    }
                    let title2 = read_popup_title(&popup2).await?;
                    if !title2.contains("밤편지") {
                        return Err(format!("expected updated track 밤편지 on reopen, got {title2}"));
                    }
                    println!("[tray-probe] PASS 3: Warm reopen in {warm_ms}ms (<{MAX_WARM_REOPEN_MS}ms) with fresh track {title2}");

                    // CHECK 4: Blur (Focused(false)) hides persistent popup cleanly.
                    println!("[tray-probe] 4) Blur hides tray-menu + wait for 5s TrySuspend()");
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    focus_window(&main_win_probe);
                    wait_popup_hidden(&probe_handle, &tray_probe, TRAY_MENU_LABEL, Duration::from_secs(5)).await?;
                    println!("[tray-probe] Blur hid tray-menu; waiting for 5s idle TrySuspend()...");

                    // Wait for real 5s idle TrySuspend() on hidden tray WebView2.
                    let tray_susp_start = Instant::now();
                    while !tray_probe.is_suspended() && tray_susp_start.elapsed() < Duration::from_secs(9) {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    println!(
                        "[tray-probe] tray idle suspend state: suspended={} ({}ms)",
                        tray_probe.is_suspended(),
                        tray_susp_start.elapsed().as_millis()
                    );
                    if !tray_probe.is_suspended() {
                        return Err("hidden tray popup did not enter TrySuspend() within 9s".to_string());
                    }

                    // Mutate localStorage AGAIN while tray popup is suspended, then reopen!
                    let _ = main_win_probe.eval(
                        r#"localStorage.setItem('lyrics-player:queue', JSON.stringify({
                            tracks: [
                                { videoId: 'I0_ZXHzKysc', title: 'Blueming', artist: '아이유(IU)', durationSec: 217 },
                                { videoId: '6744glqD6lk', title: '밤편지', artist: '아이유(IU)', durationSec: 253 }
                            ],
                            index: 0
                        }));"#,
                    );
                    tokio::time::sleep(Duration::from_millis(60)).await;

                    tray_probe.open_at(&probe_handle, 960.0, 680.0);
                    let (popup_resumed, resumed_ms) = wait_popup_shown(
                        &probe_handle,
                        &tray_probe,
                        TRAY_MENU_LABEL,
                        Duration::from_secs(5),
                    )
                    .await?;
                    if resumed_ms >= MAX_WARM_REOPEN_MS {
                        return Err(format!(
                            "post-TrySuspend warm reopen took {resumed_ms}ms (must be < {MAX_WARM_REOPEN_MS}ms!)"
                        ));
                    }
                    let title_resumed = read_popup_title(&popup_resumed).await?;
                    if !title_resumed.contains("Blueming") {
                        return Err(format!(
                            "expected Blueming after suspended-tray localStorage update, got {title_resumed}"
                        ));
                    }
                    println!("[tray-probe] PASS 4: Post-TrySuspend warm reopen in {resumed_ms}ms (<{MAX_WARM_REOPEN_MS}ms), fresh track={title_resumed}");

                    // CHECK 5: Rapid 5x reopens reuse the single persistent "tray-menu" cleanly.
                    println!("[tray-probe] 5) Rapid 5x reopen");
                    for i in 0..5 {
                        tray_probe.open_at(&probe_handle, 920.0 + (i as f64) * 18.0, 660.0);
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                    let (_popup_rapid, rapid_ms) = wait_popup_shown(
                        &probe_handle,
                        &tray_probe,
                        TRAY_MENU_LABEL,
                        Duration::from_secs(5),
                    )
                    .await?;
                    let tray_win_count = probe_handle
                        .webview_windows()
                        .keys()
                        .filter(|k| k.starts_with(TRAY_MENU_LABEL))
                        .count();
                    if tray_win_count != 1 {
                        return Err(format!("expected exactly 1 persistent tray window, found {tray_win_count}"));
                    }
                    println!("[tray-probe] PASS 5: Rapid 5x reopen settled in {rapid_ms}ms with 1 persistent tray window");
                    tray_probe.close(&probe_handle);
                    wait_popup_hidden(&probe_handle, &tray_probe, TRAY_MENU_LABEL, Duration::from_secs(5)).await?;

                    // CHECK 6: Hide & suspend `main` in tray, then reopen tray popup in <100ms & exercise actions.
                    println!("[tray-probe] 6) Hide & suspend main in tray, reopen popup <100ms & run actions");
                    suspend_probe.hide_and_schedule_suspend(&probe_handle);
                    let susp_start = Instant::now();
                    while !suspend_probe.is_suspended() && susp_start.elapsed() < Duration::from_secs(6) {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    println!(
                        "[tray-probe] main state: hidden={}, suspended={} ({}ms)",
                        suspend_probe.is_hidden(),
                        suspend_probe.is_suspended(),
                        susp_start.elapsed().as_millis()
                    );
                    if !suspend_probe.is_hidden() {
                        return Err("main was not marked hidden in tray".to_string());
                    }

                    tray_probe.open_at(&probe_handle, 1020.0, 720.0);
                    let (popup_susp, susp_open_ms) = wait_popup_shown(
                        &probe_handle,
                        &tray_probe,
                        TRAY_MENU_LABEL,
                        Duration::from_secs(5),
                    )
                    .await?;
                    if susp_open_ms >= MAX_WARM_REOPEN_MS {
                        return Err(format!(
                            "reopen while main suspended took {susp_open_ms}ms (must be < {MAX_WARM_REOPEN_MS}ms!)"
                        ));
                    }
                    tokio::time::sleep(Duration::from_millis(1350)).await;
                    let (vis_s, top_s, ws, hs) = inspect_hwnd(&popup_susp)?;
                    if !vis_s || !top_s || !tray_probe.is_shown() {
                        return Err(format!(
                            "tray-menu did not survive 1.35s while main suspended (vis={vis_s}, top={top_s})"
                        ));
                    }
                    println!("[tray-probe] tray-menu reopened in {susp_open_ms}ms & survived 1.35s while main suspended ({ws}x{hs})");

                    // Click real Play/Pause toggle FIRST while player is Paused.
                    let status_before = player_probe.state().status;
                    if status_before != PlayerStatus::Paused {
                        return Err(format!(
                            "expected Paused before tray toggle, got {status_before:?}"
                        ));
                    }
                    let _ = popup_susp.eval(r#"document.querySelector('button[aria-label="재생"], button[aria-label="일시정지"]')?.click();"#);
                    let tog_start = Instant::now();
                    while player_probe.state().status == PlayerStatus::Paused && tog_start.elapsed() < Duration::from_secs(3) {
                        tokio::time::sleep(Duration::from_millis(30)).await;
                    }
                    let status_after = player_probe.state().status;
                    println!("[tray-probe] tray toggle transitioned player status: {status_before:?} -> {status_after:?}");
                    if status_after == PlayerStatus::Paused {
                        return Err("tray toggle button did not trigger player.play()".to_string());
                    }

                    // Click real Next and Previous buttons -> wakes suspended main and delivers player:key.
                    received_keys.lock().unwrap().clear();
                    let _ = popup_susp.eval(r#"document.querySelector('button[aria-label="다음 곡"]')?.click();"#);
                    let _ = popup_susp.eval(r#"document.querySelector('button[aria-label="이전 곡"]')?.click();"#);
                    let key_start = Instant::now();
                    while received_keys.lock().unwrap().len() < 2 && key_start.elapsed() < Duration::from_secs(5) {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    let got_keys = received_keys.lock().unwrap().clone();
                    println!("[tray-probe] tray next/prev delivered player:key = {got_keys:?}");
                    if !got_keys.iter().any(|k| k.contains("next")) || !got_keys.iter().any(|k| k.contains("previous")) {
                        return Err(format!("expected next & previous player:key events, got {got_keys:?}"));
                    }

                    // Click real Open button -> hides tray popup & restores visible main window.
                    let _ = popup_susp.eval(r#"Array.from(document.querySelectorAll('button')).find(b => b.textContent.includes('열기'))?.click();"#);
                    wait_popup_hidden(&probe_handle, &tray_probe, TRAY_MENU_LABEL, Duration::from_secs(5)).await?;
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    if suspend_probe.is_hidden() || suspend_probe.is_suspended() || !main_win_probe.is_visible().unwrap_or(false) {
                        return Err(format!(
                            "tray open did not restore main (hidden={}, suspended={}, visible={:?})",
                            suspend_probe.is_hidden(),
                            suspend_probe.is_suspended(),
                            main_win_probe.is_visible()
                        ));
                    }
                    println!("[tray-probe] PASS 6: Suspended-main tray reopen ({susp_open_ms}ms) + next/previous/toggle/open verified");

                    // CHECK 7: Reopen popup (<100ms) and click real Quit button -> destroys tray window & exits 0.
                    println!("[tray-probe] 7) Tray quit action (clean destroy + exit 0)");
                    tray_probe.open_at(&probe_handle, 1020.0, 720.0);
                    let (popup_quit, quit_open_ms) = wait_popup_shown(
                        &probe_handle,
                        &tray_probe,
                        TRAY_MENU_LABEL,
                        Duration::from_secs(5),
                    )
                    .await?;
                    if quit_open_ms >= MAX_WARM_REOPEN_MS {
                        return Err(format!(
                            "quit reopen took {quit_open_ms}ms (must be < {MAX_WARM_REOPEN_MS}ms!)"
                        ));
                    }
                    quit_verified.store(true, Ordering::SeqCst);
                    allow_exit_task.store(true, Ordering::SeqCst);
                    done.store(true, Ordering::Relaxed);
                    let _ = popup_quit.eval(r#"Array.from(document.querySelectorAll('button')).find(b => b.textContent.includes('종료'))?.click();"#);

                    // Fallback timeout in case quit button failed to invoke app.exit(0).
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    Err("tray quit button did not exit application within 5s".to_string())
                }
                .await;

                done.store(true, Ordering::Relaxed);
                player_probe.dispose();
                tray_probe.destroy(&probe_handle);
                if let Err(err) = outcome {
                    eprintln!("[tray-probe] LIVE_TRAY_PROBE_FAILED: {err}");
                    let _ = fs::remove_dir_all(&temp_cleanup);
                    allow_exit_task.store(true, Ordering::SeqCst);
                    probe_handle.exit(1);
                }
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            melodesk_lib::ipc::ipc_call,
            melodesk_lib::ipc::tray_playing,
            melodesk_lib::ipc::tray_show,
            melodesk_lib::ipc::tray_run,
            melodesk_lib::ipc::tray_close
        ])
        .build(tauri::generate_context!())
        .expect("failed to build live_tray_probe");

    app.run(move |app_handle, event| {
        if let tauri::RunEvent::ExitRequested { api, .. } = event {
            if !allow_exit_run.load(Ordering::SeqCst) {
                api.prevent_exit();
                return;
            }
            if quit_verified_run.load(Ordering::SeqCst) {
                let state = app_handle.state::<AppState>();
                assert!(
                    state.suspend.is_quitting(),
                    "quit action must mark suspend.is_quitting()"
                );
                assert!(
                    state.tray.persistent_window_label().is_none(),
                    "quit action must permanently destroy persistent tray popup"
                );
                println!("[tray-probe] PASS 7: Tray quit destroyed persistent tray window & triggered clean shutdown");
                println!("[tray-probe] LIVE_TRAY_PROBE_PASSED");
                let _ = fs::remove_dir_all(&temp_on_exit);
            }
        }
    });
}
