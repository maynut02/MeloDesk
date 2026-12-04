mod dacp;
mod discovery;
mod pairing;
mod ptp;
mod rtsp;
mod session;
mod transport;

use crate::audio::lock_unpoison;
use discovery::{AirPlayDiscovery, DiscoveredSpeaker};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use session::{run_session, SessionControl, SessionError, SessionHooks};
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;

/// RAII wrapper that volatile-zeroizes a 32-byte key on drop across all normal/error/cancel paths.
pub(super) struct ZeroizingKey(pub(super) [u8; 32]);

impl Deref for ZeroizingKey {
    type Target = [u8; 32];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for ZeroizingKey {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Drop for ZeroizingKey {
    fn drop(&mut self) {
        crate::audio::zeroize_bytes(&mut self.0);
    }
}

/// RAII wrapper that volatile-zeroizes fixed-size secret buffers (e.g. 64-byte SRP keys/proofs).
pub(super) struct ZeroizingBytes<const N: usize>(pub(super) [u8; N]);

impl<const N: usize> Deref for ZeroizingBytes<N> {
    type Target = [u8; N];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<const N: usize> DerefMut for ZeroizingBytes<N> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl<const N: usize> Drop for ZeroizingBytes<N> {
    fn drop(&mut self) {
        crate::audio::zeroize_bytes(&mut self.0);
    }
}

/// RAII wrapper that volatile-zeroizes heap secret byte buffers (e.g. encoded setup plist / SRP S).
pub(super) struct ZeroizingVec(pub(super) Vec<u8>);

impl Deref for ZeroizingVec {
    type Target = [u8];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for ZeroizingVec {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Drop for ZeroizingVec {
    fn drop(&mut self) {
        crate::audio::zeroize_bytes(&mut self.0);
    }
}

#[cfg(windows)]
pub(super) fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Strips ASCII/Unicode control characters (including CR/LF/ESC) and truncates untrusted
/// network strings so peer-controlled values cannot forge lines or bloat `airplay.log`.
pub(super) fn sanitize_log_field(raw: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_chars));
    for (count, ch) in raw.chars().enumerate() {
        if count >= max_chars {
            out.push_str("...");
            break;
        }
        if ch.is_control() {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out
}

/// Writes concise AirPlay protocol diagnostics to `%LOCALAPPDATA%\MeloDesk\airplay.log`
/// (capped at 512 KiB, skipped in unit tests, silent on I/O error).
pub(crate) fn log_airplay(message: &str) {
    let clean = sanitize_log_field(message, 512);
    log::info!("[AirPlay] {clean}");
    #[cfg(not(test))]
    {
        use std::io::Write as _;
        use std::sync::OnceLock;
        use std::time::{SystemTime, UNIX_EPOCH};

        static LOG_DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
        static LOG_GATE: OnceLock<Mutex<()>> = OnceLock::new();

        let Some(dir) = LOG_DIR.get_or_init(|| {
            let base = std::env::var_os("LOCALAPPDATA")?;
            if base.is_empty() {
                return None;
            }
            let dir = PathBuf::from(base).join("MeloDesk");
            std::fs::create_dir_all(&dir).ok()?;
            Some(dir)
        }) else {
            return;
        };

        let gate = LOG_GATE.get_or_init(|| Mutex::new(()));
        let _guard = lock_unpoison(gate);
        let path = dir.join("airplay.log");
        if let Ok(meta) = std::fs::metadata(&path) {
            if meta.len() > 512 * 1024 {
                let _ = std::fs::rename(&path, dir.join("airplay.log.old"));
            }
        }
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = writeln!(file, "{}.{:03} {clean}", secs.as_secs(), secs.subsec_millis());
        }
    }
}

pub use discovery::AirPlayDeviceKind;
pub(crate) use session::{AirPlayNowPlaying, AirPlayRemoteCommand};
pub(crate) use transport::{PcmPullFn, AIRPLAY_CHANNELS, AIRPLAY_SAMPLE_RATE};

pub(crate) const DEFAULT_AIRPLAY_LATENCY_MS: u32 = 100;
pub const MIN_AIRPLAY_LATENCY_MS: u32 = 20;
pub const MAX_AIRPLAY_LATENCY_MS: u32 = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AirPlayStatus {
    Disconnected,
    Connecting,
    Connected,
    Reconnecting,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AirPlaySpeakerInfo {
    pub id: String,
    pub name: String,
    pub address: String,
    pub port: u16,
    pub model: Option<String>,
    pub device_kind: AirPlayDeviceKind,
}

impl From<&DiscoveredSpeaker> for AirPlaySpeakerInfo {
    fn from(s: &DiscoveredSpeaker) -> Self {
        Self {
            id: s.id.clone(),
            name: s.name.clone(),
            address: s.address.to_string(),
            port: s.port,
            model: s.model.clone(),
            device_kind: s.device_kind,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AirPlayState {
    pub status: AirPlayStatus,
    pub speakers: Vec<AirPlaySpeakerInfo>,
    pub active_speaker: Option<AirPlaySpeakerInfo>,
    pub latency_ms: u32,
    pub effective_lead_ms: Option<u32>,
    pub timing: Option<String>,
    pub error: Option<String>,
}

pub(crate) struct AirPlayCallbacks {
    pub on_state: Arc<dyn Fn(AirPlayState) + Send + Sync>,
    pub on_session_ready: Arc<dyn Fn(u32, u8) -> PcmPullFn + Send + Sync>,
    pub on_session_disconnected: Arc<dyn Fn(bool) + Send + Sync>,
    pub on_volume_from_device: Arc<dyn Fn(u8) + Send + Sync>,
    pub on_remote_command: Arc<dyn Fn(AirPlayRemoteCommand) + Send + Sync>,
    pub read_now_playing: Arc<dyn Fn() -> AirPlayNowPlaying + Send + Sync>,
}

struct ManagerState {
    status: AirPlayStatus,
    selected: Option<DiscoveredSpeaker>,
    effective_lead_ms: Option<u32>,
    timing: Option<String>,
    error: Option<String>,
    stop_tx: Option<watch::Sender<bool>>,
    runner_gen: u64,
    runner_handle: Option<tokio::task::JoinHandle<()>>,
}

struct AirPlayInner {
    runtime: tokio::runtime::Handle,
    device_id: String,
    latency_ms: AtomicU32,
    gen_alloc: AtomicU64,
    discovery: AirPlayDiscovery,
    callbacks: AirPlayCallbacks,
    /// Serializes AudioOutputHost sink transitions (`on_session_ready` / `on_session_disconnected`).
    /// Lock order is strictly `sink_gate` -> `state` (never `state` -> `sink_gate`).
    sink_gate: Mutex<()>,
    state: Mutex<ManagerState>,
    control: Arc<Mutex<Option<(u64, SessionControl)>>>,
}

pub(crate) struct AirPlayManager {
    inner: Arc<AirPlayInner>,
}

impl AirPlayManager {
    pub fn new(
        runtime: tokio::runtime::Handle,
        data_dir: Option<&Path>,
        callbacks: AirPlayCallbacks,
    ) -> Self {
        let device_id = load_or_create_device_id(data_dir);
        let state_cb_slot: Arc<Mutex<Option<std::sync::Weak<AirPlayInner>>>> =
            Arc::new(Mutex::new(None));
        let slot_for_disc = Arc::clone(&state_cb_slot);

        let discovery = AirPlayDiscovery::new(Arc::new(move || {
            let weak = lock_unpoison(&slot_for_disc).clone();
            if let Some(inner) = weak.and_then(|w| w.upgrade()) {
                inner.emit_state();
            }
        }));

        let inner = Arc::new(AirPlayInner {
            runtime,
            device_id,
            latency_ms: AtomicU32::new(DEFAULT_AIRPLAY_LATENCY_MS),
            gen_alloc: AtomicU64::new(0),
            discovery,
            callbacks,
            sink_gate: Mutex::new(()),
            state: Mutex::new(ManagerState {
                status: AirPlayStatus::Disconnected,
                selected: None,
                effective_lead_ms: None,
                timing: None,
                error: None,
                stop_tx: None,
                runner_gen: 0,
                runner_handle: None,
            }),
            control: Arc::new(Mutex::new(None)),
        });

        *lock_unpoison(&state_cb_slot) = Some(Arc::downgrade(&inner));
        inner.discovery.refresh();

        Self { inner }
    }

    pub fn state(&self) -> AirPlayState {
        self.inner.snapshot()
    }

    pub fn refresh(&self) -> AirPlayState {
        self.inner.discovery.refresh();
        self.inner.snapshot()
    }

    pub fn connect(&self, speaker_id: &str) -> Result<(), String> {
        let speaker = self
            .inner
            .discovery
            .find_by_id(speaker_id)
            .ok_or_else(|| "선택한 AirPlay 장치를 찾을 수 없습니다. 목록을 새로고침해 주세요.".to_string())?;
        self.inner.start_connection(speaker);
        Ok(())
    }

    pub fn disconnect(&self) {
        self.inner.stop_connection(true);
    }

    #[cfg(test)]
    pub(crate) fn force_connected_for_test(&self) {
        let mut guard = lock_unpoison(&self.inner.state);
        guard.status = AirPlayStatus::Connected;
        guard.effective_lead_ms = Some(100);
        guard.timing = Some("PTP".to_string());
    }

    pub fn set_latency_ms(&self, latency_ms: u32) {
        let clamped = latency_ms.clamp(MIN_AIRPLAY_LATENCY_MS, MAX_AIRPLAY_LATENCY_MS);
        let prev = self.inner.latency_ms.swap(clamped, Ordering::SeqCst);
        if prev == clamped {
            return;
        }
        let reconnect_speaker = {
            let guard = lock_unpoison(&self.inner.state);
            if matches!(
                guard.status,
                AirPlayStatus::Connecting | AirPlayStatus::Connected | AirPlayStatus::Reconnecting
            ) {
                guard.selected.clone()
            } else {
                None
            }
        };
        if let Some(speaker) = reconnect_speaker {
            self.inner.start_connection(speaker);
        } else {
            self.inner.emit_state();
        }
    }

    pub fn set_volume(&self, percent: u8) {
        if let Some((_, ctrl)) = lock_unpoison(&self.inner.control).as_ref() {
            ctrl.request_volume(percent.min(100));
        }
    }

    pub fn notify_media_changed(&self) {
        if let Some((_, ctrl)) = lock_unpoison(&self.inner.control).as_ref() {
            ctrl.notify_media_changed();
        }
    }

    pub fn shutdown(&self) {
        self.inner.discovery.shutdown();
        self.inner.stop_connection(false);
    }
}

impl Drop for AirPlayManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl AirPlayInner {
    fn snapshot(&self) -> AirPlayState {
        let speakers: Vec<AirPlaySpeakerInfo> = self
            .discovery
            .speakers()
            .iter()
            .map(AirPlaySpeakerInfo::from)
            .collect();
        let guard = lock_unpoison(&self.state);
        let active_speaker = guard.selected.as_ref().map(|sel| {
            speakers
                .iter()
                .find(|s| s.id.eq_ignore_ascii_case(&sel.id))
                .cloned()
                .unwrap_or_else(|| AirPlaySpeakerInfo::from(sel))
        });
        AirPlayState {
            status: guard.status,
            speakers,
            active_speaker,
            latency_ms: self.latency_ms.load(Ordering::Acquire),
            effective_lead_ms: guard.effective_lead_ms,
            timing: guard.timing.clone(),
            error: guard.error.clone(),
        }
    }

    fn emit_state(&self) {
        (self.callbacks.on_state)(self.snapshot());
    }

    fn stop_connection(&self, notify_engine: bool) {
        let (stop_gen, prev_stop, prev_handle, was_active) = {
            let mut guard = lock_unpoison(&self.state);
            let was_active = matches!(
                guard.status,
                AirPlayStatus::Connecting | AirPlayStatus::Connected | AirPlayStatus::Reconnecting
            );
            let stop_gen = self.gen_alloc.fetch_add(1, Ordering::SeqCst) + 1;
            guard.runner_gen = stop_gen;
            guard.status = AirPlayStatus::Disconnected;
            guard.selected = None;
            guard.effective_lead_ms = None;
            guard.timing = None;
            guard.error = None;
            (
                stop_gen,
                guard.stop_tx.take(),
                guard.runner_handle.take(),
                was_active,
            )
        };
        {
            let mut slot = lock_unpoison(&self.control);
            if slot.as_ref().is_some_and(|(g, _)| *g < stop_gen) {
                *slot = None;
            }
        }
        if let Some(tx) = prev_stop {
            let _ = tx.send(true);
        }
        if let Some(handle) = prev_handle {
            // Active teardown runs asynchronously on Tokio after stop_tx fires; detach cleanly.
            drop(handle);
        }
        // Notify UI of Disconnected BEFORE restoring local PC volume / reloading audio so the
        // frontend immediately flips off HomePod mode and treats restored volume as local PC sound.
        self.emit_state();
        if notify_engine && was_active {
            let _sink = lock_unpoison(&self.sink_gate);
            let should_disconnect = {
                let guard = lock_unpoison(&self.state);
                guard.runner_gen == stop_gen || guard.status == AirPlayStatus::Disconnected
            };
            if should_disconnect {
                (self.callbacks.on_session_disconnected)(false);
            }
        }
    }

    fn complete_handshake_connected(
        &self,
        generation: u64,
        lead_ms: u32,
        timing: &'static str,
        initial_vol: u8,
    ) -> PcmPullFn {
        let _sink = lock_unpoison(&self.sink_gate);
        let still_current = {
            let mut guard = lock_unpoison(&self.state);
            if guard.runner_gen == generation {
                guard.status = AirPlayStatus::Connected;
                guard.effective_lead_ms = Some(lead_ms);
                guard.timing = Some(timing.to_string());
                guard.error = None;
                true
            } else {
                false
            }
        };
        if !still_current {
            // Session was cancelled/superseded mid-handshake: never hijack local output.
            return Box::new(|out: &mut [f32]| out.fill(0.0));
        }
        let pull = (self.callbacks.on_session_ready)(lead_ms, initial_vol);
        // Re-check generation after `on_session_ready`: a concurrent `disconnect()` or new
        // `connect()` may have superseded us before it could enter `sink_gate`.
        if lock_unpoison(&self.state).runner_gen != generation {
            (self.callbacks.on_session_disconnected)(false);
            return Box::new(|out: &mut [f32]| out.fill(0.0));
        }
        drop(_sink);
        self.emit_state();
        pull
    }

    fn handle_fatal_error(&self, generation: u64, msg: String) {
        let _sink = lock_unpoison(&self.sink_gate);
        let still_current = {
            let mut guard = lock_unpoison(&self.state);
            if guard.runner_gen == generation {
                guard.status = AirPlayStatus::Error;
                guard.effective_lead_ms = None;
                guard.timing = None;
                guard.error = Some(msg);
                guard.selected = None;
                true
            } else {
                false
            }
        };
        if still_current {
            (self.callbacks.on_session_disconnected)(true);
        }
        drop(_sink);
        if still_current {
            self.emit_state();
        }
    }

    fn start_connection(self: &Arc<Self>, initial_speaker: DiscoveredSpeaker) {
        {
            let mut guard = lock_unpoison(&self.state);
            let generation = self.gen_alloc.fetch_add(1, Ordering::SeqCst) + 1;
            let prev_stop = guard.stop_tx.take();
            let prev_handle = guard.runner_handle.take();
            let (stop_tx, stop_rx) = watch::channel(false);
            guard.runner_gen = generation;
            guard.status = AirPlayStatus::Connecting;
            guard.selected = Some(initial_speaker.clone());
            guard.effective_lead_ms = None;
            guard.timing = None;
            guard.error = None;
            guard.stop_tx = Some(stop_tx);

            let inner = Arc::clone(self);
            let handle = self.runtime.spawn(async move {
                if let Some(tx) = prev_stop {
                    let _ = tx.send(true);
                }
                if let Some(h) = prev_handle {
                    let _ = tokio::time::timeout(Duration::from_secs(3), h).await;
                }
                inner
                    .run_reconnect_loop(generation, initial_speaker, stop_rx)
                    .await;
            });
            guard.runner_handle = Some(handle);
        }
        self.emit_state();
    }

    async fn run_reconnect_loop(
        self: &Arc<Self>,
        generation: u64,
        mut speaker: DiscoveredSpeaker,
        mut stop_rx: watch::Receiver<bool>,
    ) {
        let mut attempt: u32 = 0;

        loop {
            if *stop_rx.borrow() || lock_unpoison(&self.state).runner_gen != generation {
                break;
            }

            {
                let mut guard = lock_unpoison(&self.state);
                if guard.runner_gen != generation {
                    break;
                }
                guard.status = if attempt == 0 {
                    AirPlayStatus::Connecting
                } else {
                    AirPlayStatus::Reconnecting
                };
                guard.effective_lead_ms = None;
                guard.timing = None;
                if attempt == 0 {
                    guard.error = None;
                }
            }
            self.emit_state();

            let inner_ready = Arc::clone(self);
            let hooks = SessionHooks {
                on_connected: Arc::new(move |lead_ms, timing, initial_vol| {
                    inner_ready.complete_handshake_connected(
                        generation,
                        lead_ms,
                        timing,
                        initial_vol,
                    )
                }),
                on_volume_from_device: Arc::clone(&self.callbacks.on_volume_from_device),
                on_remote_command: Arc::clone(&self.callbacks.on_remote_command),
                read_now_playing: Arc::clone(&self.callbacks.read_now_playing),
            };

            let latency = self.latency_ms.load(Ordering::Acquire);
            let res = run_session(
                speaker.clone(),
                self.device_id.clone(),
                latency,
                hooks,
                stop_rx.clone(),
                generation,
                Arc::clone(&self.control),
            )
            .await;

            if *stop_rx.borrow() || lock_unpoison(&self.state).runner_gen != generation {
                break;
            }

            match res {
                Ok(()) => break,
                Err(SessionError::Fatal(msg)) => {
                    log::warn!("AirPlay fatal error on {}: {msg}", speaker.name);
                    self.handle_fatal_error(generation, msg);
                    break;
                }
                Err(SessionError::Transient(msg)) => {
                    log::warn!("AirPlay connection error on {} (attempt {}): {msg}", speaker.name, attempt + 1);
                    let was_connected = {
                        let mut guard = lock_unpoison(&self.state);
                        if guard.runner_gen != generation {
                            break;
                        }
                        let was = guard.status == AirPlayStatus::Connected;
                        guard.status = AirPlayStatus::Reconnecting;
                        guard.effective_lead_ms = None;
                        guard.timing = None;
                        guard.error = Some(msg);
                        was
                    };
                    if was_connected {
                        // Reset attempt counter after a healthy connected period; keep audio
                        // muted/paused rather than bleeding onto Windows speakers while retrying.
                        attempt = 0;
                    }
                    self.emit_state();
                }
            }

            attempt = attempt.saturating_add(1);
            let backoff_secs = (1u64 << attempt.min(5)).min(30);
            tokio::select! {
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        break;
                    }
                }
                _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
            }

            if let Some(updated) = self.discovery.find_by_id(&speaker.id) {
                speaker = updated;
            }
        }
    }
}

fn generate_device_id() -> String {
    let mut bytes = [0u8; 6];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes[0] = (bytes[0] | 0x02) & 0xFE; // Locally administered unicast MAC
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]
    )
}

fn is_valid_device_id(raw: &str) -> bool {
    if raw.len() != 17 {
        return false;
    }
    let mut count = 0usize;
    for part in raw.split(':') {
        if part.len() != 2 || !part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
        count += 1;
    }
    count == 6
}

fn load_or_create_device_id(data_dir: Option<&Path>) -> String {
    let Some(dir) = data_dir else {
        return generate_device_id();
    };
    let path: PathBuf = dir.join("airplay_device_id.txt");
    if let Ok(raw) = std::fs::read_to_string(&path) {
        let trimmed = raw.trim();
        if is_valid_device_id(trimmed) {
            return trimmed.to_ascii_uppercase();
        }
    }
    let created = generate_device_id();
    let _ = std::fs::create_dir_all(dir);
    let tmp = path.with_extension("txt.tmp");
    if std::fs::write(&tmp, created.as_bytes()).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
    created
}

#[cfg(test)]
pub(crate) mod prop_bridge {
    use super::*;
    pub(crate) use super::dacp::prop_bridge as dacp;
    pub(crate) use super::discovery::prop_bridge as discovery;
    pub(crate) use super::pairing::prop_bridge as pairing;
    pub(crate) use super::ptp::prop_bridge as ptp;
    pub(crate) use super::rtsp::prop_bridge as rtsp;
    pub(crate) use super::session::prop_bridge as session;
    pub(crate) use super::transport::prop_bridge as transport;
    pub(crate) use super::session::{AirPlayNowPlaying, AirPlayRemoteCommand};
    pub(crate) use super::dacp::DacpServer;

    pub(crate) fn sanitize_log_field(raw: &str, max_chars: usize) -> String {
        super::sanitize_log_field(raw, max_chars)
    }

    pub(crate) fn test_zeroizing_key_clears_memory(bytes: [u8; 32]) -> Result<(), String> {
        let backing = Box::new(ZeroizingKey(bytes));
        let ptr = backing.0.as_ptr();
        let raw = Box::into_raw(backing);
        let cleared = unsafe {
            std::ptr::drop_in_place(raw);
            let slice = std::slice::from_raw_parts(ptr, 32);
            let ok = slice == [0u8; 32];
            std::alloc::dealloc(raw.cast::<u8>(), std::alloc::Layout::new::<ZeroizingKey>());
            ok
        };
        if !cleared {
            return Err("AP-03: ZeroizingKey did not zeroize memory on drop".into());
        }
        Ok(())
    }

    /// B11, AP-17, AP-19: Exercises AirPlay generation races:
    /// - `Disconnected` event is emitted BEFORE `on_session_disconnected` callback (B11)
    /// - Stale `complete_handshake_connected` never strands sink active (B11, AP-17)
    /// - Superseded `handle_fatal_error` never tears down a newer generation's sink (AP-19)
    pub(crate) fn test_b11_ap17_ap19_generation_guards(
        active_gen: u64,
        stale_gen: u64,
        rt: tokio::runtime::Handle,
    ) -> Result<(), String> {
        use std::sync::atomic::AtomicBool;
        let events = Arc::new(Mutex::new(Vec::<&'static str>::new()));
        let sink_active = Arc::new(AtomicBool::new(false));
        let ev_state = Arc::clone(&events);
        let ev_disc = Arc::clone(&events);
        let sa_ready = Arc::clone(&sink_active);
        let sa_disc = Arc::clone(&sink_active);
        let inner = Arc::new(AirPlayInner {
            runtime: rt,
            device_id: "02:11:22:33:44:55".to_string(),
            latency_ms: AtomicU32::new(DEFAULT_AIRPLAY_LATENCY_MS),
            gen_alloc: AtomicU64::new(active_gen),
            discovery: AirPlayDiscovery::new(Arc::new(|| {})),
            callbacks: AirPlayCallbacks {
                on_state: Arc::new(move |st| {
                    if st.status == AirPlayStatus::Disconnected {
                        lock_unpoison(&ev_state).push("event_disconnected");
                    }
                }),
                on_session_ready: Arc::new(move |_, _| {
                    sa_ready.store(true, Ordering::SeqCst);
                    Box::new(|out: &mut [f32]| out.fill(0.0))
                }),
                on_session_disconnected: Arc::new(move |_| {
                    lock_unpoison(&ev_disc).push("cb_session_disconnected");
                    sa_disc.store(false, Ordering::SeqCst);
                }),
                on_volume_from_device: Arc::new(|_| {}),
                on_remote_command: Arc::new(|_| {}),
                read_now_playing: Arc::new(AirPlayNowPlaying::default),
            },
            sink_gate: Mutex::new(()),
            state: Mutex::new(ManagerState {
                status: AirPlayStatus::Connecting,
                selected: None,
                effective_lead_ms: None,
                timing: None,
                error: None,
                stop_tx: None,
                runner_gen: active_gen,
                runner_handle: None,
            }),
            control: Arc::new(Mutex::new(None)),
        });

        // 1. Stale generation completing handshake MUST return pure-zero pull & NOT activate sink (B11/AP-17)
        if stale_gen != active_gen {
            let mut pull = inner.complete_handshake_connected(stale_gen, 100, "PTP", 40);
            if sink_active.load(Ordering::SeqCst) {
                return Err("B11/AP-17: stale handshake activated sink!".into());
            }
            let mut buf = [0.5f32; 8];
            pull(&mut buf);
            if buf != [0.0f32; 8] {
                return Err("B11: stale handshake pull fn did not output zeros".into());
            }
        }

        // 2. Active generation connects -> sink becomes active
        let _active_pull = inner.complete_handshake_connected(active_gen, 100, "PTP", 40);
        if !sink_active.load(Ordering::SeqCst) {
            return Err("active generation failed to activate sink".into());
        }

        // 3. Stale Fatal error MUST NOT tear down active generation's sink (AP-19)
        if stale_gen != active_gen {
            inner.handle_fatal_error(stale_gen, "stale fatal".into());
            if !sink_active.load(Ordering::SeqCst) {
                return Err("AP-19: superseded generation Fatal tore down active sink!".into());
            }
        }

        // 4. stop_connection(true) MUST emit Disconnected BEFORE invoking on_session_disconnected (B11)
        lock_unpoison(&events).clear();
        inner.stop_connection(true);
        let evs = lock_unpoison(&events).clone();
        let pos_ev = evs.iter().position(|&e| e == "event_disconnected");
        let pos_cb = evs.iter().position(|&e| e == "cb_session_disconnected");
        match (pos_ev, pos_cb) {
            (Some(i), Some(j)) if i < j => {}
            _ => {
                return Err(format!(
                    "B11: Disconnected event must precede on_session_disconnected, got {evs:?}"
                ));
            }
        }
        if sink_active.load(Ordering::SeqCst) {
            return Err("AP-17: sink remained active after stop_connection".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::sync::Barrier;

    fn test_inner(
        sink_active: Arc<AtomicBool>,
        disconnect_calls: Arc<AtomicUsize>,
        ready_hook: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Arc<AirPlayInner> {
        let rt = tokio::runtime::Handle::current();
        let sa_ready = Arc::clone(&sink_active);
        let sa_disc = Arc::clone(&sink_active);
        let dc = Arc::clone(&disconnect_calls);
        Arc::new(AirPlayInner {
            runtime: rt,
            device_id: "02:11:22:33:44:55".to_string(),
            latency_ms: AtomicU32::new(DEFAULT_AIRPLAY_LATENCY_MS),
            gen_alloc: AtomicU64::new(0),
            discovery: AirPlayDiscovery::new(Arc::new(|| {})),
            callbacks: AirPlayCallbacks {
                on_state: Arc::new(|_| {}),
                on_session_ready: Arc::new(move |_, _| {
                    if let Some(ref hook) = ready_hook {
                        hook();
                    }
                    sa_ready.store(true, Ordering::SeqCst);
                    Box::new(|out: &mut [f32]| out.fill(0.0))
                }),
                on_session_disconnected: Arc::new(move |_| {
                    dc.fetch_add(1, Ordering::SeqCst);
                    sa_disc.store(false, Ordering::SeqCst);
                }),
                on_volume_from_device: Arc::new(|_| {}),
                on_remote_command: Arc::new(|_| {}),
                read_now_playing: Arc::new(AirPlayNowPlaying::default),
            },
            sink_gate: Mutex::new(()),
            state: Mutex::new(ManagerState {
                status: AirPlayStatus::Disconnected,
                selected: None,
                effective_lead_ms: None,
                timing: None,
                error: None,
                stop_tx: None,
                runner_gen: 0,
                runner_handle: None,
            }),
            control: Arc::new(Mutex::new(None)),
        })
    }

    #[test]
    fn zeroizing_key_and_vec_clear_secret_memory_on_drop() {
        let backing = Box::new(ZeroizingKey([0xA5u8; 32]));
        let ptr: *const u8 = backing.0.as_ptr();
        // SAFETY: Drop runs zeroize_bytes in place before deallocation; verify via Box::into_raw + drop_in_place.
        let raw = Box::into_raw(backing);
        unsafe {
            std::ptr::drop_in_place(raw);
            let slice = std::slice::from_raw_parts(ptr, 32);
            assert_eq!(slice, &[0u8; 32]);
            std::alloc::dealloc(raw.cast::<u8>(), std::alloc::Layout::new::<ZeroizingKey>());
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ap17_disconnect_during_handshake_never_strands_airplay_sink() {
        let sink_active = Arc::new(AtomicBool::new(false));
        let disconnect_calls = Arc::new(AtomicUsize::new(0));
        let entered_ready = Arc::new(Barrier::new(2));
        let release_ready = Arc::new(Barrier::new(2));
        let b1 = Arc::clone(&entered_ready);
        let b2 = Arc::clone(&release_ready);

        let inner = test_inner(
            Arc::clone(&sink_active),
            Arc::clone(&disconnect_calls),
            Some(Arc::new(move || {
                b1.wait();
                b2.wait();
            })),
        );

        let gen1 = {
            let mut g = lock_unpoison(&inner.state);
            let gen = inner.gen_alloc.fetch_add(1, Ordering::SeqCst) + 1;
            g.runner_gen = gen;
            g.status = AirPlayStatus::Connecting;
            gen
        };

        let inner_conn = Arc::clone(&inner);
        let conn_thread = std::thread::spawn(move || {
            let _ = inner_conn.complete_handshake_connected(gen1, 100, "PTP", 40);
        });

        // Wait until `on_session_ready` is actively executing inside `sink_gate`.
        entered_ready.wait();

        // Spawn `stop_connection(true)` on another thread: it immediately bumps `runner_gen`
        // and sets `Disconnected` before blocking on `sink_gate`.
        let inner_stop = Arc::clone(&inner);
        let stop_thread = std::thread::spawn(move || {
            inner_stop.stop_connection(true);
        });

        // Wait until `stop_connection` has flipped status to `Disconnected`.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while lock_unpoison(&inner.state).status != AirPlayStatus::Disconnected {
            assert!(std::time::Instant::now() < deadline, "stop_connection did not update state");
            std::thread::yield_now();
        }

        // Release `on_session_ready`: `complete_handshake_connected` must detect the superseded
        // generation and immediately tear down the sink.
        release_ready.wait();
        conn_thread.join().unwrap();
        stop_thread.join().unwrap();

        assert_eq!(lock_unpoison(&inner.state).status, AirPlayStatus::Disconnected);
        assert!(
            !sink_active.load(Ordering::SeqCst),
            "PC audio sink must never be stranded in AirPlay mode while Disconnected"
        );
        assert!(disconnect_calls.load(Ordering::SeqCst) >= 1);
    }

    #[tokio::test]
    async fn ap19_superseded_generation_fatal_error_never_tears_down_new_session() {
        let sink_active = Arc::new(AtomicBool::new(true));
        let disconnect_calls = Arc::new(AtomicUsize::new(0));
        let inner = test_inner(
            Arc::clone(&sink_active),
            Arc::clone(&disconnect_calls),
            None,
        );

        {
            let mut g = lock_unpoison(&inner.state);
            g.runner_gen = 2;
            g.status = AirPlayStatus::Connected;
        }

        // Stale Gen 1 reports Fatal -> must NOT disconnect Gen 2's sink or overwrite status.
        inner.handle_fatal_error(1, "stale failure".to_string());
        assert!(sink_active.load(Ordering::SeqCst));
        assert_eq!(disconnect_calls.load(Ordering::SeqCst), 0);
        assert_eq!(lock_unpoison(&inner.state).status, AirPlayStatus::Connected);

        // Active Gen 2 reports Fatal -> MUST disconnect sink and enter Error status.
        inner.handle_fatal_error(2, "real failure".to_string());
        assert!(!sink_active.load(Ordering::SeqCst));
        assert_eq!(disconnect_calls.load(Ordering::SeqCst), 1);
        assert_eq!(lock_unpoison(&inner.state).status, AirPlayStatus::Error);
    }
}
