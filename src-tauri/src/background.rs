//! Ownership of playback when the main WebView has been released. All transport
//! changes and ownership transfers run on the window thread, never the audio thread.
use crate::background_queue::{Action, Command, Plan, Queue};
use crate::ipc::AppState;
use crate::models::{PlayerKey, PlayerState, PlayerStatus, Track};
use crate::{MINI_QUEUE_WINDOW_LABEL, MINI_WINDOW_LABEL};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use tokio::sync::oneshot;

pub(crate) const RESTORE_SCRIPT: &str = "window.__MELODESK_RESTORE__ = true;";

#[derive(Deserialize, Serialize, Clone)]
pub(crate) struct Navigation {
    urls: Vec<String>,
    index: usize,
    scroll: f64,
}

#[derive(Deserialize)]
pub(crate) struct Checkpoint {
    plan: Plan,
    navigation: Navigation,
}

#[derive(Serialize, Deserialize, Clone, Copy)]
pub(crate) struct Sound {
    volume: u8,
    muted: bool,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Restore {
    plan: Arc<Plan>,
    player: PlayerState,
    sound: Option<Sound>,
    // Only live restores carry navigation. A fresh app launch must never autoplay.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    navigation: Option<Navigation>,
}

struct Session {
    plan: Arc<Plan>,
    navigation: Navigation,
    requesting: Option<String>,
    ready: Option<oneshot::Sender<()>>,
    // During the brief interval from snapshot to listener registration, neither
    // side can safely advance the queue. Drain in order once ownership transfers.
    pending: Option<Vec<Transport>>,
}

#[derive(Default)]
struct Inner {
    session: Option<Session>,
    preview: Option<Arc<Queue>>,
    sound: Option<Sound>,
}

pub(crate) struct Background {
    inner: Mutex<Inner>,
    opening: tokio::sync::Mutex<()>,
    saved: PathBuf,
}

impl Background {
    pub(crate) fn new(saved: PathBuf) -> Self {
        Self {
            inner: Mutex::default(),
            opening: tokio::sync::Mutex::new(()),
            saved,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn parked(&self) -> bool {
        self.lock().session.is_some()
    }

    pub(crate) fn track(&self) -> Option<Track> {
        self.lock()
            .session
            .as_ref()
            .map(|s| s.plan.current().clone())
    }

    pub(crate) fn has_saved_playback(&self) -> bool {
        self.saved.is_file()
    }

    pub(crate) fn save_on_quit(&self, player: PlayerState) {
        let data = {
            let inner = self.lock();
            let Some(session) = &inner.session else {
                return;
            };
            Restore {
                plan: session.plan.clone(),
                player,
                navigation: None,
                sound: inner.sound,
            }
        };
        let tmp = self.saved.with_extension("json.tmp");
        let write = || -> std::io::Result<()> {
            std::fs::write(&tmp, serde_json::to_vec(&data)?)?;
            std::fs::rename(&tmp, &self.saved)
        };
        if let Err(err) = write() {
            log::warn!("Could not save background playback: {err}");
        }
    }

    fn read_saved(&self) -> Option<Restore> {
        Self::decode_saved(&std::fs::read(&self.saved).ok()?)
    }

    fn decode_saved(bytes: &[u8]) -> Option<Restore> {
        let mut saved: Restore = serde_json::from_slice(bytes).ok()?;
        saved.navigation = None;
        saved
            .plan
            .is_valid_for(saved.player.video_id.as_deref()?)
            .then_some(saved)
    }

    /// Called after the quiet period on the UI thread. Preserve the native HWND:
    /// WASAPI, taskbar integration and the SMTC session must outlive the surface.
    pub(crate) fn park(
        &self,
        app: &AppHandle,
        checkpoint: Checkpoint,
        state: &PlayerState,
    ) -> bool {
        if !matches!(state.status, PlayerStatus::Playing | PlayerStatus::Paused)
            || !state
                .video_id
                .as_deref()
                .is_some_and(|id| checkpoint.plan.is_valid_for(id))
            || app.get_webview_window("google-login").is_some()
        {
            return false;
        }
        let Some(webview) = app.get_webview("main") else {
            return false;
        };
        {
            let mut inner = self.lock();
            if inner.session.is_some() {
                return false;
            }
            inner.session = Some(Session {
                plan: Arc::new(checkpoint.plan),
                navigation: checkpoint.navigation,
                requesting: None,
                ready: None,
                pending: None,
            });
        }
        if let Err(err) = webview.close() {
            self.lock().session = None;
            log::warn!("Could not detach the main view: {err}");
            return false;
        }
        self.lock().preview = None;
        // An unfinished recommendation request no longer has a JS listener.
        let state = app.state::<AppState>();
        if state.account.is_connected() {
            request_suggestions(app, &state);
        }
        true
    }

    /// Coalesce tray, single-instance and mini-return requests. Keep the pill
    /// interactive while WebView2 starts; never reveal a blank main window.
    pub(crate) async fn ensure_view(&self, app: &AppHandle) -> bool {
        let _opening = self.opening.lock().await;
        let rx = {
            let mut inner = self.lock();
            let Some(session) = &mut inner.session else {
                return true;
            };
            let (tx, rx) = oneshot::channel();
            session.ready = Some(tx);
            rx
        };
        let app_build = app.clone();
        let built = tauri::async_runtime::spawn_blocking(move || build_view(&app_build)).await;
        let shown = match built {
            Ok(Ok(())) => matches!(
                tokio::time::timeout(Duration::from_secs(8), rx).await,
                Ok(Ok(()))
            ),
            other => {
                log::error!("Could not create the main view: {other:?}");
                false
            }
        };
        if shown {
            return true;
        }
        let pending = {
            let mut inner = self.lock();
            let Some(session) = &mut inner.session else {
                return true;
            };
            session.ready = None;
            session.pending.take().unwrap_or_default()
        };
        if let Some(view) = app.get_webview("main") {
            let _ = view.close();
        }
        for event in pending {
            dispatch(app, event);
        }
        false
    }
}

fn build_view(app: &AppHandle) -> tauri::Result<()> {
    let window = app.get_window("main").ok_or(tauri::Error::WindowNotFound)?;
    let builder =
        tauri::webview::WebviewBuilder::new("main", tauri::WebviewUrl::App("index.html".into()))
            .auto_resize()
            .disable_drag_drop_handler()
            .background_color(tauri::window::Color(0x12, 0x14, 0x1c, 0xff))
            .devtools(cfg!(debug_assertions))
            .initialization_script(RESTORE_SCRIPT)
            .on_navigation(crate::is_allowed_app_navigation);
    #[cfg(windows)]
    let builder = builder.additional_browser_args(crate::SHARED_WEBVIEW_BROWSER_ARGS);
    window.add_child(
        builder,
        tauri::PhysicalPosition::new(0, 0),
        window.inner_size()?,
    )?;
    let win = app
        .get_webview_window("main")
        .ok_or(tauri::Error::WindowNotFound)?;
    crate::suspend::configure_main_webview(&win);
    Ok(())
}

#[tauri::command]
pub(crate) fn background_restore(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Option<Restore> {
    if window.label() != "main" {
        return None;
    }
    let mut inner = state.background.lock();
    let sound = inner.sound;
    let Some(session) = &mut inner.session else {
        drop(inner);
        return state.background.read_saved();
    };
    session.ready.as_ref()?;
    session.pending.get_or_insert_default();
    Some(Restore {
        plan: session.plan.clone(),
        player: state.player.state(),
        sound,
        navigation: Some(session.navigation.clone()),
    })
}

#[tauri::command]
pub(crate) fn background_ready(window: WebviewWindow, app: AppHandle, state: State<'_, AppState>) {
    if window.label() != "main" {
        return;
    }
    let mut inner = state.background.lock();
    if let Some(session) = inner.session.as_mut() {
        let Some(pending) = session.pending.take() else {
            return;
        };
        let ready = session.ready.take();
        inner.session = None;
        inner.sound = None;
        drop(inner);
        for event in pending {
            event.emit(&app);
        }
        if let Some(tx) = ready {
            let _ = tx.send(());
        }
    } else {
        drop(inner);
        let _ = std::fs::remove_file(&state.background.saved);
    }
}

pub(crate) enum Transport {
    Key(PlayerKey),
    Jump {
        video_id: String,
        index: Option<u64>,
    },
    Ended(PlayerState),
    Crossfaded(String),
}

impl Transport {
    fn emit(self, app: &AppHandle) {
        let _ = match self {
            Self::Key(key) => app.emit_to("main", "player:key", key),
            Self::Jump { video_id, index } => app.emit_to(
                "main",
                "player:jumpTo",
                serde_json::json!({ "videoId": video_id, "index": index }),
            ),
            Self::Ended(state) => app.emit_to("main", "player:changed", state),
            Self::Crossfaded(id) => app.emit_to("main", "player:crossfaded", id),
        };
    }
}

pub(crate) fn dispatch(app: &AppHandle, event: Transport) {
    let target = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(state) = target.try_state::<AppState>() else {
            return;
        };
        if state.suspend.is_quitting() {
            return;
        }
        let mut inner = state.background.lock();
        let Some(session) = &mut inner.session else {
            drop(inner);
            state
                .suspend
                .deliver_to_main(&target, move |h| event.emit(h));
            return;
        };
        if let Some(pending) = &mut session.pending {
            pending.push(event);
            return;
        }
        let player = &state.player;
        let command = match &event {
            Transport::Key(PlayerKey::Next) => Command::Next,
            Transport::Key(PlayerKey::Previous) => Command::Previous(player.state().position_ms),
            Transport::Jump { video_id, index } => Command::Jump {
                video_id,
                index: *index,
            },
            Transport::Crossfaded(id) => Command::Crossfaded(id),
            Transport::Ended(ended) => {
                if ended.video_id.as_deref() != Some(&session.plan.current().video_id)
                    || player.state().status != PlayerStatus::Ended
                {
                    return;
                }
                Command::Ended
            }
        };
        let action = Arc::make_mut(&mut session.plan).apply(command);
        let plan = session.plan.clone();
        drop(inner);
        match action {
            Action::Stay => return,
            Action::Rewind => return player.seek(0),
            Action::Replay => {
                player.seek(0);
                player.play();
            }
            Action::Play => player.play(),
            Action::Load => {
                let next = plan.current();
                player.load_at_with_duration(
                    next.video_id.clone(),
                    true,
                    0,
                    next.duration_sec.unwrap_or(0).saturating_mul(1000),
                );
            }
            Action::Promoted => {}
        }
        player.set_next(plan.next_id().map(str::to_owned));
        crate::emit_mini(&target, &state.window_mode, "mini:tracks", plan.queue());
        state.tray.notify_track(&target, plan.current());
        request_suggestions(&target, &state);
    });
}

fn request_suggestions(app: &AppHandle, state: &AppState) {
    let from = {
        let mut inner = state.background.lock();
        let Some(session) = &mut inner.session else {
            return;
        };
        let Some(from) = session.plan.request() else {
            return;
        };
        if session.requesting.as_deref() == Some(from) {
            return;
        }
        session.requesting = Some(from.to_owned());
        from.to_owned()
    };
    let music = state.music.clone();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let result = music.fetch_up_next(&from).await;
        let target = app.clone();
        let _ = app.run_on_main_thread(move || {
            let state = target.state::<AppState>();
            let mut inner = state.background.lock();
            let Some(session) = &mut inner.session else {
                return;
            };
            if session.requesting.as_deref() != Some(&from) || session.pending.is_some() {
                return;
            }
            session.requesting = None;
            let Ok(tracks) = result else { return };
            if !Arc::make_mut(&mut session.plan).suggest(&from, tracks) {
                return;
            }
            let plan = session.plan.clone();
            drop(inner);
            state.player.set_next(plan.next_id().map(str::to_owned));
            crate::emit_mini(&target, &state.window_mode, "mini:tracks", plan.queue());
            request_suggestions(&target, &state);
        });
    });
}

// The compact windows share their own WebView2 environment, not the main
// profile. Only pass playback data, never arbitrary storage keys or credentials.
#[tauri::command]
pub(crate) fn mini_publish(
    window: WebviewWindow,
    app: AppHandle,
    state: State<'_, AppState>,
    queue: Option<Queue>,
) {
    if window.label() != "main" {
        return;
    }
    let mut inner = state.background.lock();
    if inner.session.is_some() {
        return;
    }
    let preview = queue.filter(|_| state.window_mode.is_mini()).map(Arc::new);
    inner.preview = preview.clone();
    drop(inner);
    crate::emit_mini(&app, &state.window_mode, "mini:tracks", &preview);
}

#[tauri::command]
pub(crate) fn mini_tracks(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> tauri::Result<tauri::ipc::InvokeResponseBody> {
    use tauri::ipc::IpcResponse;
    if !matches!(window.label(), MINI_WINDOW_LABEL | MINI_QUEUE_WINDOW_LABEL) {
        return ().body();
    }
    // Encode the borrowed queue directly; a playlist may hold thousands of rows.
    let inner = state.background.lock();
    inner
        .session
        .as_ref()
        .map(|s| s.plan.queue())
        .or(inner.preview.as_deref())
        .body()
}

#[tauri::command]
pub(crate) fn mini_sound(
    window: WebviewWindow,
    state: State<'_, AppState>,
    sound: Option<Sound>,
) -> Option<Sound> {
    let mut inner = state.background.lock();
    match window.label() {
        "main" => inner.sound.take(),
        MINI_WINDOW_LABEL => {
            if let Some(value) = sound.filter(|s| s.volume <= 100) {
                inner.sound = Some(value);
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cold_launch_discards_navigation_and_rejects_mismatched_or_corrupt_playback() {
        let mut data = json!({
            "plan": {
                "queue": {
                    "tracks": [{"videoId": "aaaaaaaaaaa", "title": "첫 곡", "artist": "artist"}],
                    "index": 0
                },
                "repeat": "off", "upNext": false
            },
            "player": PlayerState {
                status: PlayerStatus::Playing, video_id: Some("aaaaaaaaaaa".into()),
                position_ms: 42000, duration_ms: 120000, ..PlayerState::default()
            },
            "navigation": { "urls": ["/play/aaaaaaaaaaa"], "index": 0, "scroll": 0 },
            "sound": {"volume": 21, "muted": true}
        });
        let saved = Background::decode_saved(&serde_json::to_vec(&data).unwrap()).unwrap();
        assert!(saved.navigation.is_none());
        assert_eq!(saved.player.position_ms, 42000);
        assert_eq!(saved.sound.unwrap().volume, 21);
        data["player"]["videoId"] = json!("bbbbbbbbbbb");
        assert!(Background::decode_saved(&serde_json::to_vec(&data).unwrap()).is_none());
        assert!(Background::decode_saved(b"{").is_none());
    }
}
