use crate::audio::{lock_unpoison, zeroize_bytes};
use plist::{Date, Dictionary, Value};
use rand::RngCore;
use sha2::{Digest, Sha256};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::{watch, Notify};

use super::dacp::DacpServer;
use super::discovery::DiscoveredSpeaker;
use super::pairing::{Pairing, PairingError};
use super::ptp::{clock_id_from_device_id, PtpClock};
use super::rtsp::{decode_binary_plist_bounded, encode_plist, Message, Rtsp, Wire};
use super::transport::{AirPlayTransport, PcmPullFn, AIRPLAY_SAMPLE_RATE, RTP_FRAMES};
use super::{log_airplay, ZeroizingKey, ZeroizingVec};

const MAX_RECEIVER_LATENCY_FRAMES: i64 = 441_000; // 10 seconds @ 44.1 kHz

/// Clamps untrusted receiver `latencyMin`/`latencyMax` values in `i64` space before narrowing
/// to `u32`, guaranteeing `floor <= ceiling` so `lead_frames_init.clamp(floor, ceiling)` can
/// never panic on truncation (e.g. `latencyMax = 0x1_0000_0005`).
fn clamp_receiver_lead_frames(
    lead_frames_init: u32,
    latency_min: Option<i64>,
    latency_max: Option<i64>,
) -> (u32, u32, u32) {
    let floor_i64 = latency_min.unwrap_or(0).clamp(0, MAX_RECEIVER_LATENCY_FRAMES);
    let ceiling_i64 = latency_max
        .unwrap_or(88_200)
        .clamp(0, MAX_RECEIVER_LATENCY_FRAMES)
        .max(floor_i64);
    let floor = floor_i64 as u32;
    let ceiling = (ceiling_i64 as u32).max(floor);
    let lead = lead_frames_init.clamp(floor, ceiling);
    (lead, floor, ceiling)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AirPlayRemoteCommand {
    Play,
    Pause,
    PlayPause,
    Stop,
    Next,
    Previous,
}

impl AirPlayRemoteCommand {
    pub(super) fn from_name(raw: &str) -> Option<Self> {
        let s = raw.trim();
        if s.eq_ignore_ascii_case("play") || s.eq_ignore_ascii_case("playresume") {
            Some(Self::Play)
        } else if s.eq_ignore_ascii_case("pause") {
            Some(Self::Pause)
        } else if s.eq_ignore_ascii_case("playpause") || s.eq_ignore_ascii_case("toggleplaypause") {
            Some(Self::PlayPause)
        } else if s.eq_ignore_ascii_case("stop") {
            Some(Self::Stop)
        } else if s.eq_ignore_ascii_case("next")
            || s.eq_ignore_ascii_case("nextitem")
            || s.eq_ignore_ascii_case("nexttrack")
        {
            Some(Self::Next)
        } else if s.eq_ignore_ascii_case("previous")
            || s.eq_ignore_ascii_case("prev")
            || s.eq_ignore_ascii_case("previtem")
            || s.eq_ignore_ascii_case("previoustrack")
        {
            Some(Self::Previous)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct AirPlayNowPlaying {
    pub video_id: Option<String>,
    pub title: String,
    pub artist: String,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub playing: bool,
}

pub struct SessionHooks {
    pub on_connected: Arc<dyn Fn(u32, &'static str, u8) -> PcmPullFn + Send + Sync>,
    pub on_volume_from_device: Arc<dyn Fn(u8) + Send + Sync>,
    pub on_remote_command: Arc<dyn Fn(AirPlayRemoteCommand) + Send + Sync>,
    pub read_now_playing: Arc<dyn Fn() -> AirPlayNowPlaying + Send + Sync>,
}

#[derive(Debug)]
pub enum SessionError {
    Fatal(String),
    Transient(String),
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Fatal(m) | Self::Transient(m) => f.write_str(m),
        }
    }
}

impl From<io::Error> for SessionError {
    fn from(value: io::Error) -> Self {
        Self::Transient(value.to_string())
    }
}

impl From<PairingError> for SessionError {
    fn from(value: PairingError) -> Self {
        if value.is_fatal() {
            Self::Fatal(value.to_string())
        } else {
            Self::Transient(value.to_string())
        }
    }
}

/// Maps HomePod dB volume (`-30..0 dB`, `-144` silent) to `0..=100` slider scale.
fn volume_percent_from_db(db: f64) -> u8 {
    if db <= -30.0 {
        return 0;
    }
    ((db + 30.0) / 0.3).round().clamp(0.0, 100.0) as u8
}

/// Maps `0..=100` slider scale to HomePod dB volume (`-144` for 0%, `-30..0 dB` for 1..100%).
fn db_from_volume_percent(percent: u8) -> f64 {
    let p = percent.min(100);
    if p == 0 {
        -144.0
    } else {
        (p as f64) * 0.3 - 30.0
    }
}

/// MediaRemote `NowPlayingClient` protobuf: processIdentifier=1, bundleIdentifier=2, displayName=7.
fn encode_mr_client(process_id: u32, bundle: &str, display_name: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + bundle.len() + display_name.len());
    out.push(0x08);
    write_varint(&mut out, process_id as u64);
    write_proto_text(&mut out, 2, bundle);
    write_proto_text(&mut out, 7, display_name);
    out
}

fn write_varint(out: &mut Vec<u8>, mut n: u64) {
    while n >= 0x80 {
        out.push((n as u8) | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

fn write_proto_text(out: &mut Vec<u8>, field: u8, text: &str) {
    let bytes = text.as_bytes();
    out.push((field << 3) | 2);
    write_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

fn supported_commands_mask(playing: bool) -> u8 {
    // Matches Apple MediaRemote & AirMini/SMTC semantics on HomePodOS:
    // enable Pause(1) while playing and Play(0) while paused (keeping PlayPause(2)=false
    // so HomePod top-panel taps emit explicit Pause(1)/Play(0) commands cleanly),
    // plus Stop(3), Next(4), Previous(5).
    const STOP_NEXT_PREV: u8 = (1 << 3) | (1 << 4) | (1 << 5);
    if playing {
        (1 << 1) | STOP_NEXT_PREV
    } else {
        (1 << 0) | STOP_NEXT_PREV
    }
}

fn map_command_code(code: i64) -> Option<AirPlayRemoteCommand> {
    match code {
        0 => Some(AirPlayRemoteCommand::Play),
        1 => Some(AirPlayRemoteCommand::Pause),
        2 => Some(AirPlayRemoteCommand::PlayPause),
        3 => Some(AirPlayRemoteCommand::Stop),
        4 => Some(AirPlayRemoteCommand::Next),
        5 => Some(AirPlayRemoteCommand::Previous),
        _ => None,
    }
}

fn parse_command_value(val: &Value) -> Option<AirPlayRemoteCommand> {
    match val {
        Value::Integer(n) => {
            let code = n
                .as_signed()
                .or_else(|| n.as_unsigned().and_then(|u| i64::try_from(u).ok()))?;
            map_command_code(code)
        }
        Value::Real(f) if f.is_finite() && f.fract() == 0.0 => map_command_code(*f as i64),
        Value::String(s) => {
            let trimmed = s.trim();
            if let Ok(code) = trimmed.parse::<i64>() {
                return map_command_code(code);
            }
            AirPlayRemoteCommand::from_name(trimmed)
        }
        _ => None,
    }
}

fn extract_command_field(dict: &Dictionary) -> Option<AirPlayRemoteCommand> {
    for key in [
        "modernMediaRemoteCommand",
        "mediaRemoteCommand",
        "kMRMediaRemoteCommand",
        "command",
    ] {
        if let Some(val) = dict.get(key) {
            if let Some(cmd) = parse_command_value(val) {
                return Some(cmd);
            }
        }
    }
    None
}

fn parse_remote_command(dict: &Dictionary) -> Option<AirPlayRemoteCommand> {
    let kind = dict.get("type").and_then(Value::as_string);
    if let Some(k) = kind {
        if k != "sendMediaRemoteCommand"
            && !dict.contains_key("modernMediaRemoteCommand")
            && !dict.contains_key("mediaRemoteCommand")
        {
            return None;
        }
    }
    if let Some(cmd) = extract_command_field(dict) {
        return Some(cmd);
    }
    if let Some(params) = dict.get("params").and_then(Value::as_dictionary) {
        if let Some(cmd) = extract_command_field(params) {
            return Some(cmd);
        }
    }
    None
}

fn uuid_v4_upper() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0F) | 0x40;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    format!(
        "{:02X}{:02X}{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        bytes[0], bytes[1], bytes[2], bytes[3],
        bytes[4], bytes[5],
        bytes[6], bytes[7],
        bytes[8], bytes[9],
        bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

fn peer_dict(id: &str, clock_id: u64, address: &str) -> Value {
    let mut d = Dictionary::new();
    d.insert("ID".into(), Value::String(id.to_string()));
    d.insert("DeviceType".into(), Value::Integer(0.into()));
    d.insert(
        "SupportsClockPortMatchingOverride".into(),
        Value::Boolean(false),
    );
    d.insert(
        "Addresses".into(),
        Value::Array(vec![Value::String(address.to_string())]),
    );
    if clock_id != 0 {
        d.insert("ClockID".into(), Value::Integer((clock_id as i64).into()));
    }
    Value::Dictionary(d)
}

fn plist_port(dict: &Dictionary, key: &str) -> io::Result<u16> {
    let val = dict
        .get(key)
        .and_then(Value::as_signed_integer)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("Missing {key}")))?;
    if !(1..=65535).contains(&val) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Invalid receiver port {val}"),
        ));
    }
    Ok(val as u16)
}

fn parse_volume_db(text: &str) -> Option<f64> {
    let rest = text.split_once("volume:")?.1.trim_start();
    let bytes = rest.as_bytes();
    let mut end = 0usize;
    if bytes.first() == Some(&b'-') {
        end = 1;
    }
    while end < bytes.len() && (bytes[end].is_ascii_digit() || bytes[end] == b'.') {
        end += 1;
    }
    if end == 0 || (end == 1 && bytes[0] == b'-') {
        return None;
    }
    let db = rest[..end].parse::<f64>().ok()?;
    db.is_finite().then_some(db)
}

struct VolumeSyncState {
    receiver_volume: Option<u8>,
    revision: u64,
    in_flight_writes: u32,
}

pub struct SessionControl {
    volume_tx: watch::Sender<Option<u8>>,
    media_notify: Arc<Notify>,
}

impl SessionControl {
    pub fn request_volume(&self, percent: u8) {
        let _ = self.volume_tx.send(Some(percent.min(100)));
    }

    pub fn notify_media_changed(&self) {
        self.media_notify.notify_one();
    }
}

fn zeroize_shk_in_value(val: &mut Value) {
    if let Value::Dictionary(ref mut root) = val {
        if let Some(Value::Array(arr)) = root.get_mut("streams") {
            if let Some(Value::Dictionary(d)) = arr.first_mut() {
                if let Some(Value::Data(shk)) = d.get_mut("shk") {
                    zeroize_bytes(shk);
                }
            }
        }
    }
}

/// RAII guard for the audio SETUP plist dictionary that zeroizes `streams[0]["shk"]` on all paths.
struct ShkPlistGuard(Value);

impl Drop for ShkPlistGuard {
    fn drop(&mut self) {
        zeroize_shk_in_value(&mut self.0);
    }
}

/// Races a handshake/RTSP future against `stop_rx` so cancelled sessions terminate immediately.
async fn cancellable<F, T, E>(
    stop_rx: &mut watch::Receiver<bool>,
    fut: F,
) -> Result<Option<T>, SessionError>
where
    F: std::future::Future<Output = Result<T, E>>,
    SessionError: From<E>,
{
    if *stop_rx.borrow() {
        return Ok(None);
    }
    tokio::select! {
        biased;
        _ = stop_rx.wait_for(|&stopped| stopped) => Ok(None),
        res = fut => res.map(Some).map_err(SessionError::from),
    }
}

fn clear_control_if_generation(
    control_slot: &Arc<Mutex<Option<(u64, SessionControl)>>>,
    generation: u64,
) {
    let mut slot = lock_unpoison(control_slot);
    if slot.as_ref().is_some_and(|(g, _)| *g == generation) {
        *slot = None;
    }
}

pub async fn run_session(
    speaker: DiscoveredSpeaker,
    device_id: String,
    requested_latency_ms: u32,
    hooks: SessionHooks,
    mut stop_rx: watch::Receiver<bool>,
    generation: u64,
    control_slot: Arc<Mutex<Option<(u64, SessionControl)>>>,
) -> Result<(), SessionError> {
    let startup_timeout = Duration::from_secs(20);
    let Some(wire) = cancellable(
        &mut stop_rx,
        Wire::connect(speaker.address, speaker.port, startup_timeout),
    )
    .await?
    else {
        return Ok(());
    };
    let rtsp = Arc::new(Rtsp::new(wire));

    let mut pairing = Pairing::new();
    if cancellable(&mut stop_rx, pairing.run(&rtsp)).await?.is_none() {
        return Ok(());
    }
    rtsp.encrypt(
        pairing.derive_key("Control-Salt", "Control-Write-Encryption-Key")?,
        pairing.derive_key("Control-Salt", "Control-Read-Encryption-Key")?,
    )
    .await?;

    let mut transport = AirPlayTransport::bind(rtsp.local_addr(), speaker.address)?;
    let vol_state = Arc::new(Mutex::new(VolumeSyncState {
        receiver_volume: None,
        revision: 0,
        in_flight_writes: 0,
    }));
    let media_notify = Arc::new(Notify::new());

    if *stop_rx.borrow() {
        return Ok(());
    }
    // Start DACP (`_dacp._tcp`) control server before Base SETUP so the receiver can
    // discover `iTunes_Ctrl_<DACP-ID>` for instant volume pushes and remote commands.
    let dacp = {
        let on_cmd = Arc::clone(&hooks.on_remote_command);
        let notify = Arc::clone(&media_notify);
        let on_vol_cb = Arc::clone(&hooks.on_volume_from_device);
        let vs = Arc::clone(&vol_state);
        match DacpServer::start(
            rtsp.local_addr(),
            speaker.address,
            rtsp.dacp_id().to_string(),
            rtsp.active_remote().to_string(),
            Arc::new(move |cmd| {
                on_cmd(cmd);
                notify.notify_one();
            }),
            Arc::new(move |db| {
                let pct = volume_percent_from_db(db);
                let changed = {
                    let mut guard = lock_unpoison(&vs);
                    guard.revision = guard.revision.wrapping_add(1);
                    if guard.receiver_volume != Some(pct) {
                        guard.receiver_volume = Some(pct);
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    on_vol_cb(pct);
                }
            }),
        )
        .await
        {
            Ok(server) => Some(server),
            Err(err) => {
                log_airplay(&format!("DACP server bind failed (continuing): {err}"));
                None
            }
        }
    };

    let mut ptp =
        PtpClock::try_start(speaker.address, clock_id_from_device_id(&device_id)).map(Arc::new);
    let timing_label: &'static str = if ptp.is_some() { "PTP" } else { "NTP" };

    let local_ip = rtsp.local_addr().to_string();
    let peer_id = uuid_v4_upper();

    let mut setup = Dictionary::new();
    setup.insert("deviceID".into(), Value::String(device_id.clone()));
    setup.insert("macAddress".into(), Value::String(device_id));
    setup.insert("sessionUUID".into(), Value::String(uuid_v4_upper()));
    setup.insert("isMultiSelectAirPlay".into(), Value::Boolean(true));
    setup.insert("groupContainsGroupLeader".into(), Value::Boolean(false));
    setup.insert("name".into(), Value::String("MeloDesk".into()));
    setup.insert("model".into(), Value::String("Windows".into()));
    setup.insert("osName".into(), Value::String("Windows".into()));
    setup.insert("osVersion".into(), Value::String("10.0".into()));
    setup.insert("sourceVersion".into(), Value::String("745.83".into()));
    setup.insert("senderSupportsRelay".into(), Value::Boolean(false));
    setup.insert("statsCollectionEnabled".into(), Value::Boolean(false));
    if let Some(ref clock) = ptp {
        setup.insert("timingProtocol".into(), Value::String("PTP".into()));
        setup.insert("groupUUID".into(), Value::String(uuid_v4_upper()));
        setup.insert(
            "timingPeerInfo".into(),
            peer_dict(&peer_id, clock.clock_id(), &local_ip),
        );
        setup.insert(
            "timingPeerList".into(),
            Value::Array(vec![peer_dict(&peer_id, clock.clock_id(), &local_ip)]),
        );
    } else {
        setup.insert("timingProtocol".into(), Value::String("NTP".into()));
        setup.insert(
            "timingPort".into(),
            Value::Integer((transport.timing_port() as i64).into()),
        );
    }

    let base_res = cancellable(
        &mut stop_rx,
        rtsp.plist("SETUP", None, &Value::Dictionary(setup), true),
    )
    .await;
    let base_resp = match base_res {
        Ok(Some(r)) => r,
        Ok(None) => {
            if let Some(clock) = ptp.take() {
                clock.stop();
            }
            if let Some(server) = dacp {
                server.stop().await;
            }
            return Ok(());
        }
        Err(err) => {
            if let Some(clock) = ptp.take() {
                clock.stop();
            }
            if let Some(server) = dacp {
                server.stop().await;
            }
            return Err(err);
        }
    };
    let base_val = decode_binary_plist_bounded(&base_resp.body)?;
    let base_dict = base_val
        .as_dictionary()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid base SETUP plist"))?;
    let event_port = plist_port(base_dict, "eventPort")?;

    let events_wire_res = cancellable(
        &mut stop_rx,
        Wire::connect(speaker.address, event_port, startup_timeout),
    )
    .await;
    let mut events_wire = match events_wire_res {
        Ok(Some(w)) => w,
        Ok(None) => {
            if let Some(clock) = ptp.take() {
                clock.stop();
            }
            if let Some(server) = dacp {
                server.stop().await;
            }
            return Ok(());
        }
        Err(err) => {
            if let Some(clock) = ptp.take() {
                clock.stop();
            }
            if let Some(server) = dacp {
                server.stop().await;
            }
            return Err(err);
        }
    };
    events_wire.encrypt(
        pairing.derive_key("Events-Salt", "Events-Read-Encryption-Key")?,
        pairing.derive_key("Events-Salt", "Events-Write-Encryption-Key")?,
    )?;
    drop(pairing);

    let event_has_failed = Arc::new(AtomicBool::new(false));
    let event_failed = Arc::new(Mutex::new(None::<String>));
    let event_stop = Arc::new(AtomicBool::new(false));
    let on_cmd_ev = Arc::clone(&hooks.on_remote_command);
    let event_notify_c = Arc::clone(&media_notify);
    let event_has_failed_c = Arc::clone(&event_has_failed);
    let event_failed_c = Arc::clone(&event_failed);
    let event_stop_c = Arc::clone(&event_stop);
    let event_task = tokio::spawn(async move {
        run_event_loop(
            events_wire,
            event_stop_c,
            event_has_failed_c,
            event_failed_c,
            on_cmd_ev,
            event_notify_c,
        )
        .await;
    });

    let mut recorded = false;
    let session_result: Result<(), SessionError> = async {
        let min_ms = if ptp.is_some() { 20 } else { 250 };
        let lead_frames_init =
            (requested_latency_ms.max(min_ms) as u64 * AIRPLAY_SAMPLE_RATE as u64 / 1000) as u32;
        let requested_frames = if ptp.is_some() {
            lead_frames_init.max(3528)
        } else {
            lead_frames_init
        };

        if let Some(ref clock) = ptp {
            if *stop_rx.borrow() {
                return Ok(());
            }
            tokio::select! {
                biased;
                _ = stop_rx.wait_for(|&stopped| stopped) => {
                    clock.stop();
                    return Ok(());
                }
                _ = clock.settle(Duration::from_secs(2)) => {}
            }
            if cancellable(&mut stop_rx, rtsp.send("RECORD", None, None, None, &[], true))
                .await?
                .is_none()
            {
                return Ok(());
            }
            recorded = true;
        }

        let mut audio_key = ZeroizingKey([0u8; 32]);
        rand::thread_rng().fill_bytes(&mut *audio_key);

        let mut stream_req = Dictionary::new();
        stream_req.insert("audioFormat".into(), Value::Integer(0x800i64.into()));
        stream_req.insert("audioMode".into(), Value::String("default".into()));
        stream_req.insert(
            "controlPort".into(),
            Value::Integer((transport.control_port() as i64).into()),
        );
        stream_req.insert("ct".into(), Value::Integer(1i64.into()));
        stream_req.insert("isMedia".into(), Value::Boolean(true));
        stream_req.insert(
            "latencyMin".into(),
            Value::Integer((requested_frames as i64).into()),
        );
        stream_req.insert(
            "latencyMax".into(),
            Value::Integer((88_200u32.max(requested_frames) as i64).into()),
        );
        stream_req.insert("spf".into(), Value::Integer((RTP_FRAMES as i64).into()));
        stream_req.insert(
            "sr".into(),
            Value::Integer((AIRPLAY_SAMPLE_RATE as i64).into()),
        );
        stream_req.insert("type".into(), Value::Integer(96i64.into()));
        stream_req.insert("supportsDynamicStreamID".into(), Value::Boolean(false));
        stream_req.insert(
            "streamConnectionID".into(),
            Value::Integer((rtsp.session_id() as i64).into()),
        );
        stream_req.insert("shk".into(), Value::Data(audio_key.to_vec()));

        let mut streams_wrapper = Dictionary::new();
        streams_wrapper.insert(
            "streams".into(),
            Value::Array(vec![Value::Dictionary(stream_req)]),
        );
        let setup_root = ShkPlistGuard(Value::Dictionary(streams_wrapper));
        let encoded_setup = ZeroizingVec(encode_plist(&setup_root.0)?);
        drop(setup_root);
        let Some(stream_resp) = cancellable(
            &mut stop_rx,
            rtsp.send(
                "SETUP",
                None,
                Some(&encoded_setup),
                Some("application/x-apple-binary-plist"),
                &[],
                true,
            ),
        )
        .await?
        else {
            return Ok(());
        };
        drop(encoded_setup);

        let stream_val = decode_binary_plist_bounded(&stream_resp.body)?;
        let stream_dict = stream_val
            .as_dictionary()
            .and_then(|d| d.get("streams"))
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_dictionary)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "Invalid audio SETUP response")
            })?;

        let (lead_frames, floor, ceiling) = clamp_receiver_lead_frames(
            lead_frames_init,
            stream_dict.get("latencyMin").and_then(Value::as_signed_integer),
            stream_dict.get("latencyMax").and_then(Value::as_signed_integer),
        );
        let lead_ms = ((lead_frames as f64) * 1000.0 / AIRPLAY_SAMPLE_RATE as f64).round() as u32;
        log_airplay(&format!(
            "Connected {} ({}) {timing_label} lead={lead_ms}ms (window {floor}..{ceiling} frames, dacp_port={:?})",
            speaker.name,
            speaker.address,
            dacp.as_ref().map(DacpServer::port)
        ));

        let data_port = plist_port(stream_dict, "dataPort")?;
        let ctrl_port = plist_port(stream_dict, "controlPort")?;
        let ssrc = if ptp.is_some() { 0 } else { rtsp.session_id() };
        transport.configure(
            data_port,
            ctrl_port,
            audio_key,
            lead_frames,
            ssrc,
            ptp.clone(),
        )?;

        if let Some(ref clock) = ptp {
            let peers = Value::Array(vec![
                peer_dict(&peer_id, clock.clock_id(), &local_ip),
                peer_dict(&uuid_v4_upper(), 0, &speaker.address.to_string()),
            ]);
            if cancellable(&mut stop_rx, rtsp.plist("SETPEERSX", None, &peers, true))
                .await?
                .is_none()
            {
                return Ok(());
            }
        } else {
            if cancellable(&mut stop_rx, rtsp.send("RECORD", None, None, None, &[], true))
                .await?
                .is_none()
            {
                return Ok(());
            }
            recorded = true;
        }

        let session_hdr = rtsp.session_id().to_string();
        let rtp_info = format!("seq={};rtptime={}", transport.sequence(), transport.timestamp());
        if cancellable(
            &mut stop_rx,
            rtsp.send(
                "FLUSH",
                None,
                None,
                None,
                &[
                    ("Session", &session_hdr),
                    ("RTP-Info", &rtp_info),
                    ("Range", "npt=0-"),
                ],
                true,
            ),
        )
        .await?
        .is_none()
        {
            return Ok(());
        }

        // Read HomePod's current volume FIRST so connecting never blasts an unexpected volume level!
        let initial_volume = match cancellable(&mut stop_rx, query_receiver_volume(&rtsp)).await {
            Ok(None) => return Ok(()),
            Ok(Some(Some(pct))) => pct,
            _ => {
                let fallback = 25u8;
                let _ = cancellable(&mut stop_rx, write_receiver_volume(&rtsp, fallback)).await;
                fallback
            }
        };
        {
            let mut vs = lock_unpoison(&vol_state);
            if vs.receiver_volume.is_none() {
                vs.receiver_volume = Some(initial_volume);
            }
        }

        let (volume_tx, mut volume_rx) = watch::channel::<Option<u8>>(None);
        {
            let mut slot = lock_unpoison(&control_slot);
            if *stop_rx.borrow() || slot.as_ref().is_some_and(|(g, _)| *g > generation) {
                return Ok(());
            }
            *slot = Some((
                generation,
                SessionControl {
                    volume_tx,
                    media_notify: Arc::clone(&media_notify),
                },
            ));
        }

        let pull_pcm = (hooks.on_connected)(lead_ms, timing_label, initial_volume);
        transport.start(pull_pcm)?;

        // Advertise MediaRemote client, dynamic supported commands, and live NowPlaying state.
        let mut np_sync = NowPlayingSyncState::default();
        if let Err(err) = send_mr_client(&rtsp).await {
            log_airplay(&format!("MediaRemote client init failed: {err}"));
        }
        let initial_snap = (hooks.read_now_playing)();
        if let Err(err) = send_now_playing(&rtsp, &initial_snap, &mut np_sync, true).await {
            log_airplay(&format!("MediaRemote initial NowPlaying failed: {err}"));
        }

        let poll_period = Duration::from_millis(250);
        let mut poll_interval =
            tokio::time::interval_at(tokio::time::Instant::now() + poll_period, poll_period);
        poll_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut tick: u64 = 0;
        let mut next_stats = Instant::now() + Duration::from_secs(60);

        loop {
            tokio::select! {
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        break;
                    }
                }
                changed = volume_rx.changed() => {
                    if changed.is_ok() {
                        let target = *volume_rx.borrow_and_update();
                        if let Some(pct) = target {
                            {
                                let mut vs = lock_unpoison(&vol_state);
                                vs.receiver_volume = Some(pct);
                                vs.revision = vs.revision.wrapping_add(1);
                                vs.in_flight_writes += 1;
                            }
                            let res = cancellable(&mut stop_rx, write_receiver_volume(&rtsp, pct)).await;
                            {
                                let mut vs = lock_unpoison(&vol_state);
                                vs.in_flight_writes = vs.in_flight_writes.saturating_sub(1);
                            }
                            if res?.is_none() {
                                break;
                            }
                        }
                    }
                }
                _ = media_notify.notified() => {
                    let snap = (hooks.read_now_playing)();
                    let _ = send_now_playing(&rtsp, &snap, &mut np_sync, false).await;
                }
                _ = poll_interval.tick() => {
                    if *stop_rx.borrow() {
                        break;
                    }
                    if let Some(err) = transport.failure() {
                        return Err(SessionError::Transient(format!("AirPlay audio transport failed: {err}")));
                    }
                    if event_has_failed.load(Ordering::Acquire) {
                        if let Some(err) = lock_unpoison(&event_failed).clone() {
                            return Err(SessionError::Transient(format!("HomePod event channel failed: {err}")));
                        }
                    }
                    let now = Instant::now();
                    if now >= next_stats {
                        let ptp_ex = ptp.as_ref().map_or(0, |p| p.exchanges());
                        log::info!("{}", transport.stats_summary(timing_label, lead_ms, ptp_ex));
                        next_stats = now + Duration::from_secs(60);
                    }

                    // Poll HomePod's own volume (skipped while local slider write is in flight).
                    let poll_rev = {
                        let vs = lock_unpoison(&vol_state);
                        if vs.in_flight_writes == 0 {
                            Some(vs.revision)
                        } else {
                            None
                        }
                    };
                    if let Some(rev) = poll_rev {
                        let Some(vol_opt) = cancellable(&mut stop_rx, query_receiver_volume(&rtsp)).await? else {
                            break;
                        };
                        if let Some(pct) = vol_opt {
                            let changed = {
                                let mut vs = lock_unpoison(&vol_state);
                                if vs.revision == rev && vs.receiver_volume != Some(pct) {
                                    vs.receiver_volume = Some(pct);
                                    true
                                } else {
                                    false
                                }
                            };
                            if changed {
                                log_airplay(&format!("HomePod volume changed -> {pct}%"));
                                (hooks.on_volume_from_device)(pct);
                            }
                        }
                    }

                    if tick.is_multiple_of(8) {
                        if cancellable(
                            &mut stop_rx,
                            rtsp.send("POST", Some("/feedback"), None, None, &[], true),
                        )
                        .await?
                        .is_none()
                        {
                            break;
                        }
                        let snap = (hooks.read_now_playing)();
                        if np_sync.should_push_periodic(&snap, now) {
                            let _ = send_now_playing(&rtsp, &snap, &mut np_sync, false).await;
                        }
                    }
                    tick = tick.wrapping_add(1);
                }
            }
        }
        Ok(())
    }
    .await;

    // Clean teardown regardless of how session ended — only clear our own generation's control slot.
    clear_control_if_generation(&control_slot, generation);
    event_stop.store(true, Ordering::Release);
    transport.stop();
    // Release PTP sockets (UDP 319/320) immediately after audio stops and BEFORE network
    // TEARDOWN/DACP timeouts so fast reconnects never fall back to high-latency NTP.
    if let Some(clock) = ptp.take() {
        clock.stop();
        drop(clock);
    }

    if recorded {
        let _ = send_mr_command(
            &rtsp,
            "clearNowPlaying",
            Dictionary::new(),
            Some(Duration::from_secs(2)),
        )
        .await;
        let session_hdr = rtsp.session_id().to_string();
        let _ = rtsp
            .send_with_timeout(
                "TEARDOWN",
                None,
                None,
                None,
                &[("Session", &session_hdr)],
                false,
                Duration::from_secs(2),
            )
            .await;
    }

    rtsp.close().await;
    event_task.abort();
    let _ = event_task.await;
    if let Some(server) = dacp {
        server.stop().await;
    }
    if let Err(ref err) = session_result {
        log_airplay(&format!("Session ended with error: {err}"));
    } else {
        log_airplay("Session closed cleanly");
    }

    session_result
}

async fn run_event_loop(
    mut wire: Wire,
    stop: Arc<AtomicBool>,
    has_failed: Arc<AtomicBool>,
    failed: Arc<Mutex<Option<String>>>,
    on_remote_command: Arc<dyn Fn(AirPlayRemoteCommand) + Send + Sync>,
    media_notify: Arc<Notify>,
) {
    while !stop.load(Ordering::Acquire) {
        let msg = match wire.read_message().await {
            Ok(m) => m,
            Err(err) => {
                if !stop.load(Ordering::Acquire) {
                    *lock_unpoison(&failed) = Some(err.to_string());
                    has_failed.store(true, Ordering::Release);
                }
                break;
            }
        };
        if let Err(err) = wire.reply(&msg, 200, None).await {
            if !stop.load(Ordering::Acquire) {
                *lock_unpoison(&failed) = Some(err.to_string());
                has_failed.store(true, Ordering::Release);
            }
            break;
        }
        handle_event_message(&msg, &on_remote_command, &media_notify);
    }
}

fn handle_event_message(
    msg: &Message,
    on_remote_command: &Arc<dyn Fn(AirPlayRemoteCommand) + Send + Sync>,
    media_notify: &Arc<Notify>,
) {
    if msg.body.is_empty() {
        return;
    }
    let is_plist = msg
        .header("content-type")
        .is_some_and(|ct| ct.as_bytes().windows(5).any(|w| w.eq_ignore_ascii_case(b"plist")))
        || msg.body.starts_with(b"bplist");
    if !is_plist {
        return;
    }
    let dict = match decode_binary_plist_bounded(&msg.body) {
        Ok(Value::Dictionary(dict)) => dict,
        Ok(_) => {
            log_airplay("Event: non-dictionary plist ignored");
            return;
        }
        Err(err) => {
            log_airplay(&format!("Event: plist decode failed: {err}"));
            return;
        }
    };

    let kind = dict
        .get("type")
        .and_then(Value::as_string)
        .unwrap_or("(untyped)");
    if let Some(cmd) = parse_remote_command(&dict) {
        log_airplay(&format!("Event {kind} -> remote command {cmd:?}"));
        on_remote_command(cmd);
        media_notify.notify_one();
    } else if kind == "updateInfo" {
        log_airplay("Event: updateInfo");
    } else {
        let keys: Vec<&str> = dict.keys().map(String::as_str).collect();
        log_airplay(&format!("Event: {kind} keys={keys:?}"));
    }
}

async fn query_receiver_volume(rtsp: &Rtsp) -> io::Result<Option<u8>> {
    let reply = rtsp
        .send(
            "GET_PARAMETER",
            None,
            Some(b"volume\r\n"),
            Some("text/parameters"),
            &[],
            false,
        )
        .await?;
    if reply.status() != 200 {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(&reply.body);
    let Some(db) = parse_volume_db(&text) else {
        return Ok(None);
    };
    Ok(Some(volume_percent_from_db(db)))
}

async fn write_receiver_volume(rtsp: &Rtsp, percent: u8) -> io::Result<()> {
    let db = db_from_volume_percent(percent);
    let val = format!("{db:.4}");
    rtsp.parameter("volume", &val).await?;
    Ok(())
}

async fn send_mr_command(
    rtsp: &Rtsp,
    cmd_type: &str,
    params: Dictionary,
    timeout: Option<Duration>,
) -> io::Result<Message> {
    let mut body = Dictionary::new();
    body.insert("type".into(), Value::String(cmd_type.into()));
    body.insert("params".into(), Value::Dictionary(params));
    let val = Value::Dictionary(body);
    if let Some(t) = timeout {
        let encoded = encode_plist(&val)?;
        rtsp.send_with_timeout(
            "POST",
            Some("/command"),
            Some(&encoded),
            Some("application/x-apple-binary-plist"),
            &[],
            false,
            t,
        )
        .await
    } else {
        rtsp.plist("POST", Some("/command"), &val, false).await
    }
}

async fn send_mr_client(rtsp: &Rtsp) -> io::Result<()> {
    let client_data = encode_mr_client(
        std::process::id(),
        "com.melodesk.desktop",
        "MeloDesk",
    );
    let mut params = Dictionary::new();
    params.insert("mrNowPlayingClient".into(), Value::Data(client_data));
    let reply = send_mr_command(rtsp, "updateMRNowPlayingClient", params, None).await?;
    log_airplay(&format!(
        "MediaRemote updateMRNowPlayingClient -> {}",
        reply.status()
    ));
    Ok(())
}

async fn send_mr_supported_commands(rtsp: &Rtsp, mask: u8) -> io::Result<u16> {
    let mut commands = Vec::with_capacity(6);
    for code in 0..6i64 {
        let mut cmd = Dictionary::new();
        cmd.insert("kCommandInfoCommandKey".into(), Value::Integer(code.into()));
        cmd.insert(
            "kCommandInfoEnabledKey".into(),
            Value::Boolean((mask & (1u8 << code)) != 0),
        );
        commands.push(Value::Data(encode_plist(&Value::Dictionary(cmd))?));
    }
    let mut params = Dictionary::new();
    params.insert(
        "mrSupportedCommandsFromSender".into(),
        Value::Array(commands),
    );
    let reply = send_mr_command(rtsp, "updateMRSupportedCommands", params, None).await?;
    log_airplay(&format!(
        "MediaRemote updateMRSupportedCommands(mask={mask:#08b}) -> {}",
        reply.status()
    ));
    Ok(reply.status())
}

const NOW_PLAYING_REFRESH_INTERVAL: Duration = Duration::from_secs(10);
const NOW_PLAYING_DRIFT_THRESHOLD_MS: u64 = 500;

#[derive(Default)]
struct NowPlayingSyncState {
    last_supported_mask: Option<u8>,
    last_sent_playing: Option<bool>,
    last_track_id: Option<(Option<String>, String, String, i64)>,
    last_pushed: Option<(Instant, AirPlayNowPlaying)>,
}

impl NowPlayingSyncState {
    fn track_id_for(&mut self, video_id: Option<&str>, title: &str, artist: &str) -> i64 {
        if let Some((ref vid, ref t, ref a, id)) = self.last_track_id {
            if vid.as_deref() == video_id && t == title && a == artist {
                return id;
            }
        }
        let mut h = Sha256::new();
        h.update(video_id.unwrap_or("").as_bytes());
        h.update(b"\n");
        h.update(title.as_bytes());
        h.update(b"\n");
        h.update(artist.as_bytes());
        let digest = h.finalize();
        let raw = i64::from_be_bytes([
            digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
        ]);
        let id = raw & i64::MAX;
        self.last_track_id = Some((
            video_id.map(ToString::to_string),
            title.to_string(),
            artist.to_string(),
            id,
        ));
        id
    }

    /// Returns whether a periodic 2s `/feedback` tick should resend MediaRemote NowPlaying plists.
    /// HomePod interpolates `ElapsedTime` locally using `Timestamp` + `PlaybackRate`, so we skip
    /// redundant plist encodes/RTSP RPCs while paused or within 10s / 500ms of expected playback.
    fn should_push_periodic(&self, snap: &AirPlayNowPlaying, now: Instant) -> bool {
        let Some((sent_at, ref prev)) = self.last_pushed else {
            return true;
        };
        if prev.video_id != snap.video_id
            || prev.title != snap.title
            || prev.artist != snap.artist
            || prev.duration_ms != snap.duration_ms
            || prev.playing != snap.playing
        {
            return true;
        }
        if !snap.playing {
            return prev.position_ms != snap.position_ms;
        }
        let elapsed = now.saturating_duration_since(sent_at);
        if elapsed >= NOW_PLAYING_REFRESH_INTERVAL {
            return true;
        }
        let projected_ms = prev.position_ms.saturating_add(elapsed.as_millis() as u64);
        snap.position_ms.abs_diff(projected_ms) > NOW_PLAYING_DRIFT_THRESHOLD_MS
    }
}

async fn send_now_playing(
    rtsp: &Rtsp,
    snap: &AirPlayNowPlaying,
    sync_state: &mut NowPlayingSyncState,
    log_statuses: bool,
) -> io::Result<()> {
    let mask = supported_commands_mask(snap.playing);
    if sync_state.last_supported_mask != Some(mask) {
        let _ = send_mr_supported_commands(rtsp, mask).await?;
        sync_state.last_supported_mask = Some(mask);
    }

    let title = if snap.title.trim().is_empty() {
        "MeloDesk"
    } else {
        snap.title.as_str()
    };
    let track_id = sync_state.track_id_for(snap.video_id.as_deref(), title, &snap.artist);

    let mut info = Dictionary::new();
    info.insert(
        "kMRMediaRemoteNowPlayingInfoTitle".into(),
        Value::String(title.to_string()),
    );
    info.insert(
        "kMRMediaRemoteNowPlayingInfoArtist".into(),
        Value::String(snap.artist.clone()),
    );
    info.insert(
        "kMRMediaRemoteNowPlayingInfoAlbum".into(),
        Value::String(String::new()),
    );
    info.insert(
        "kMRMediaRemoteNowPlayingInfoUniqueIdentifier".into(),
        Value::Integer(track_id.into()),
    );
    info.insert(
        "kMRMediaRemoteNowPlayingInfoElapsedTime".into(),
        Value::Real(snap.position_ms as f64 / 1000.0),
    );
    info.insert(
        "kMRMediaRemoteNowPlayingInfoDuration".into(),
        Value::Real(snap.duration_ms as f64 / 1000.0),
    );
    info.insert(
        "kMRMediaRemoteNowPlayingInfoPlaybackRate".into(),
        Value::Real(if snap.playing { 1.0 } else { 0.0 }),
    );
    info.insert(
        "kMRMediaRemoteNowPlayingInfoDefaultPlaybackRate".into(),
        Value::Real(1.0),
    );
    info.insert(
        "kMRMediaRemoteNowPlayingInfoTimestamp".into(),
        Value::Date(Date::from(SystemTime::now())),
    );
    info.insert(
        "kMRMediaRemoteNowPlayingInfoMediaType".into(),
        Value::String("MRMediaRemoteMediaTypeMusic".into()),
    );

    let mut inner_params = Dictionary::new();
    inner_params.insert("type".into(), Value::String("npi-text".into()));
    inner_params.insert("mergePolicy".into(), Value::String("replace".into()));
    inner_params.insert("params".into(), Value::Dictionary(info));

    let np_reply = send_mr_command(rtsp, "updateMRNowPlayingInfo", inner_params, None).await?;

    let state_status = if log_statuses || sync_state.last_sent_playing != Some(snap.playing) {
        let mut state_params = Dictionary::new();
        state_params.insert(
            "mrPlaybackState".into(),
            Value::Integer((if snap.playing { 1i64 } else { 2i64 }).into()),
        );
        let state_reply =
            send_mr_command(rtsp, "updateMRPlaybackState", state_params, None).await?;
        if state_reply.status() == 200 {
            sync_state.last_sent_playing = Some(snap.playing);
        }
        state_reply.status()
    } else {
        200
    };

    sync_state.last_pushed = Some((Instant::now(), snap.clone()));

    if log_statuses || np_reply.status() != 200 || state_status != 200 {
        log_airplay(&format!(
            "MediaRemote nowPlaying={} state(playing={})={}",
            np_reply.status(),
            snap.playing,
            state_status
        ));
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod prop_bridge {
    use super::*;

    pub(crate) fn clamp_receiver_lead_frames(
        lead_frames_init: u32,
        latency_min: Option<i64>,
        latency_max: Option<i64>,
    ) -> (u32, u32, u32) {
        super::clamp_receiver_lead_frames(lead_frames_init, latency_min, latency_max)
    }

    pub(crate) fn volume_percent_from_db(db: f64) -> u8 {
        super::volume_percent_from_db(db)
    }

    pub(crate) fn db_from_volume_percent(percent: u8) -> f64 {
        super::db_from_volume_percent(percent)
    }

    pub(crate) fn parse_volume_db(text: &str) -> Option<f64> {
        super::parse_volume_db(text)
    }

    pub(crate) fn plist_port(dict: &Dictionary, key: &str) -> io::Result<u16> {
        super::plist_port(dict, key)
    }

    pub(crate) fn parse_remote_command(dict: &Dictionary) -> Option<AirPlayRemoteCommand> {
        super::parse_remote_command(dict)
    }

    pub(crate) fn should_push_periodic(
        prev: &AirPlayNowPlaying,
        next: &AirPlayNowPlaying,
        elapsed: Duration,
    ) -> bool {
        let now = Instant::now();
        let sync = NowPlayingSyncState {
            last_supported_mask: None,
            last_sent_playing: None,
            last_track_id: None,
            last_pushed: Some((now - elapsed, prev.clone())),
        };
        sync.should_push_periodic(next, now)
    }

    /// AP-03: Verifies `ShkPlistGuard` zeroizes `streams[0]["shk"]` in place on Drop without cloning.
    pub(crate) fn test_shk_plist_guard_zeroizes_on_drop(secret: [u8; 32]) -> Result<(), String> {
        let mut stream_dict = Dictionary::new();
        stream_dict.insert("shk".into(), Value::Data(secret.to_vec()));
        let mut root = Dictionary::new();
        root.insert("streams".into(), Value::Array(vec![Value::Dictionary(stream_dict)]));
        let mut guard = ShkPlistGuard(Value::Dictionary(root));
        // Inspect backing Vec bytes directly before and after calling zeroize_shk_in_value (exact Drop body)
        zeroize_shk_in_value(&mut guard.0);
        let after = guard
            .0
            .as_dictionary()
            .and_then(|d| d.get("streams"))
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(Value::as_dictionary)
            .and_then(|d| d.get("shk"))
            .and_then(Value::as_data)
            .ok_or("missing shk after zeroize")?;
        if after != [0u8; 32] {
            return Err("AP-03: ShkPlistGuard did not zeroize shk bytes".into());
        }
        Ok(())
    }

    /// AP-18: Verifies generation-tagged `clear_control_if_generation` never wipes a newer generation's control.
    pub(crate) fn test_ap18_generation_control_slot(gen_old: u64, gen_new: u64) -> Result<(), String> {
        let slot: Arc<Mutex<Option<(u64, SessionControl)>>> = Arc::new(Mutex::new(None));
        let (tx, _rx) = tokio::sync::watch::channel(None);
        let ctrl = SessionControl {
            volume_tx: tx,
            media_notify: Arc::new(tokio::sync::Notify::new()),
        };
        *lock_unpoison(&slot) = Some((gen_new, ctrl));
        clear_control_if_generation(&slot, gen_old);
        let still_there = lock_unpoison(&slot).as_ref().map(|(g, _)| *g);
        if gen_old != gen_new && still_there != Some(gen_new) {
            return Err(format!("AP-18: stale gen {gen_old} cleared active gen {gen_new}"));
        }
        clear_control_if_generation(&slot, gen_new);
        if lock_unpoison(&slot).is_some() {
            return Err(format!("AP-18: matching gen {gen_new} failed to clear slot"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receiver_volume_maps_back_to_slider_scale() {
        assert_eq!(parse_volume_db("volume: -22.5000\r\n"), Some(-22.5));
        assert_eq!(parse_volume_db("volume:-144.0"), Some(-144.0));
        assert_eq!(parse_volume_db("foo: 1\r\nvolume:   0.0\r\n"), Some(0.0));
        assert_eq!(parse_volume_db("volume: --5"), None);
        assert_eq!(parse_volume_db("other: -10.0"), None);

        assert_eq!(volume_percent_from_db(-144.0), 0);
        assert_eq!(volume_percent_from_db(-30.0), 0);
        assert_eq!(volume_percent_from_db(-27.0), 10);
        assert_eq!(volume_percent_from_db(-22.5), 25);
        assert_eq!(volume_percent_from_db(0.0), 100);
        assert_eq!(db_from_volume_percent(0), -144.0);
        assert!((db_from_volume_percent(25) - (-22.5)).abs() < 1e-6);
        assert!((db_from_volume_percent(100) - 0.0).abs() < 1e-6);
    }

    #[test]
    fn homepod_touch_commands_map_to_media_actions() {
        for (code, expected) in [
            (0i64, Some(AirPlayRemoteCommand::Play)),
            (1, Some(AirPlayRemoteCommand::Pause)),
            (2, Some(AirPlayRemoteCommand::PlayPause)),
            (3, Some(AirPlayRemoteCommand::Stop)),
            (4, Some(AirPlayRemoteCommand::Next)),
            (5, Some(AirPlayRemoteCommand::Previous)),
            (24, None),
        ] {
            let mut d = Dictionary::new();
            d.insert("type".into(), Value::String("sendMediaRemoteCommand".into()));
            d.insert("modernMediaRemoteCommand".into(), Value::Integer(code.into()));
            let raw = encode_plist(&Value::Dictionary(d)).unwrap();
            let decoded = decode_binary_plist_bounded(&raw).unwrap();
            assert_eq!(
                parse_remote_command(decoded.as_dictionary().unwrap()),
                expected
            );
        }
    }

    #[test]
    fn mr_client_protobuf_and_plist_roundtrip() {
        let client = encode_mr_client(150, "local.airmini", "AirMini");
        assert_eq!(&client[..5], &[8, 0x96, 1, 0x12, 13]);
        assert_eq!(&client[5..18], b"local.airmini");
        assert_eq!(&client[18..20], &[0x3A, 7]);
        assert_eq!(&client[20..27], b"AirMini");

        let mut d = Dictionary::new();
        d.insert("track".into(), Value::Integer(123456789012345i64.into()));
        d.insert("client".into(), Value::Data(client.clone()));
        let decoded = decode_binary_plist_bounded(&encode_plist(&Value::Dictionary(d)).unwrap()).unwrap();
        let map = decoded.as_dictionary().unwrap();
        assert_eq!(
            map.get("track").and_then(Value::as_signed_integer),
            Some(123456789012345)
        );
        assert_eq!(map.get("client").and_then(Value::as_data), Some(client.as_slice()));
    }

    #[test]
    fn supported_commands_mask_tracks_play_pause_state() {
        let playing_mask = supported_commands_mask(true);
        let paused_mask = supported_commands_mask(false);
        assert_eq!(playing_mask & (1 << 0), 0, "Play disabled while playing");
        assert_ne!(playing_mask & (1 << 1), 0, "Pause enabled while playing");
        assert_eq!(playing_mask & (1 << 2), 0, "PlayPause toggle stays disabled");
        assert_ne!(paused_mask & (1 << 0), 0, "Play enabled while paused");
        assert_eq!(paused_mask & (1 << 1), 0, "Pause disabled while paused");
        assert_eq!(paused_mask & (1 << 2), 0, "PlayPause toggle stays disabled");
        for bit in [3u8, 4, 5] {
            assert_ne!(playing_mask & (1 << bit), 0);
            assert_ne!(paused_mask & (1 << bit), 0);
        }
    }

    #[test]
    fn parse_remote_command_handles_variants_and_ignores_unrelated_events() {
        // Real (float64) command code
        let mut real_dict = Dictionary::new();
        real_dict.insert("type".into(), Value::String("sendMediaRemoteCommand".into()));
        real_dict.insert("modernMediaRemoteCommand".into(), Value::Real(1.0));
        assert_eq!(
            parse_remote_command(&real_dict),
            Some(AirPlayRemoteCommand::Pause)
        );

        // Nested params dict + symbolic string command
        let mut params = Dictionary::new();
        params.insert("command".into(), Value::String("togglePlayPause".into()));
        let mut nested = Dictionary::new();
        nested.insert("type".into(), Value::String("sendMediaRemoteCommand".into()));
        nested.insert("params".into(), Value::Dictionary(params));
        assert_eq!(
            parse_remote_command(&nested),
            Some(AirPlayRemoteCommand::PlayPause)
        );

        // Unrelated updateInfo event must be ignored
        let mut info = Dictionary::new();
        info.insert("type".into(), Value::String("updateInfo".into()));
        info.insert("command".into(), Value::Integer(1.into()));
        assert_eq!(parse_remote_command(&info), None);
    }

    #[tokio::test]
    async fn event_loop_replies_200_dispatches_command_and_wakes_media_notify() {
        use tokio::io::AsyncWriteExt;
        use tokio::net::{TcpListener, TcpStream};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (client, server) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let client_wire = Wire::from_stream(client.unwrap()).unwrap();
        let (mut server_stream, _) = server.unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let has_failed = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(Mutex::new(None::<String>));
        let received = Arc::new(Mutex::new(Vec::<AirPlayRemoteCommand>::new()));
        let media_notify = Arc::new(Notify::new());

        let stop_c = Arc::clone(&stop);
        let has_failed_c = Arc::clone(&has_failed);
        let failed_c = Arc::clone(&failed);
        let received_c = Arc::clone(&received);
        let notify_c = Arc::clone(&media_notify);
        let task = tokio::spawn(async move {
            run_event_loop(
                client_wire,
                stop_c,
                has_failed_c,
                failed_c,
                Arc::new(move |cmd| received_c.lock().unwrap().push(cmd)),
                notify_c,
            )
            .await;
        });

        let mut payload = Dictionary::new();
        payload.insert("type".into(), Value::String("sendMediaRemoteCommand".into()));
        payload.insert("modernMediaRemoteCommand".into(), Value::Integer(1.into()));
        let body = encode_plist(&Value::Dictionary(payload)).unwrap();
        let req = format!(
            "POST /event RTSP/1.0\r\nCSeq: 7\r\nContent-Type: application/x-apple-binary-plist\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        server_stream.write_all(req.as_bytes()).await.unwrap();
        server_stream.write_all(&body).await.unwrap();

        let mut server_wire = Wire::from_stream(server_stream).unwrap();
        let reply = tokio::time::timeout(Duration::from_secs(2), server_wire.read_message())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reply.status(), 200);
        assert_eq!(reply.header("cseq"), Some("7"));

        tokio::time::timeout(Duration::from_secs(2), media_notify.notified())
            .await
            .unwrap();
        assert_eq!(*received.lock().unwrap(), vec![AirPlayRemoteCommand::Pause]);

        stop.store(true, Ordering::Release);
        task.abort();
        let _ = task.await;
    }

    #[test]
    fn now_playing_sync_skips_redundant_periodic_pushes_and_detects_changes_or_drift() {
        let mut sync = NowPlayingSyncState::default();
        let base = Instant::now();
        let snap = AirPlayNowPlaying {
            video_id: Some("I0_ZXHzKysc".to_string()),
            title: "Blueming".to_string(),
            artist: "IU".to_string(),
            position_ms: 10_000,
            duration_ms: 217_000,
            playing: true,
        };
        assert!(sync.should_push_periodic(&snap, base));
        let id1 = sync.track_id_for(snap.video_id.as_deref(), &snap.title, &snap.artist);
        let id2 = sync.track_id_for(snap.video_id.as_deref(), &snap.title, &snap.artist);
        assert_eq!(id1, id2);
        sync.last_pushed = Some((base, snap.clone()));

        // 2s later with accurate playback progression: no redundant push.
        let mut t2 = snap.clone();
        t2.position_ms = 12_050;
        assert!(!sync.should_push_periodic(&t2, base + Duration::from_secs(2)));

        // Seek / >500ms drift triggers immediate push.
        let mut seeked = snap.clone();
        seeked.position_ms = 45_000;
        assert!(sync.should_push_periodic(&seeked, base + Duration::from_secs(2)));

        // >=10s periodic heartbeat triggers refresh while playing.
        let mut t10 = snap.clone();
        t10.position_ms = 20_000;
        assert!(sync.should_push_periodic(&t10, base + Duration::from_secs(10)));

        // Paused with unchanged state skips periodic push indefinitely.
        let mut paused = snap.clone();
        paused.playing = false;
        sync.last_pushed = Some((base, paused.clone()));
        assert!(!sync.should_push_periodic(&paused, base + Duration::from_secs(60)));

        // Changing track triggers immediate push.
        let mut next = paused.clone();
        next.video_id = Some("6744glqD6lk".to_string());
        assert!(sync.should_push_periodic(&next, base + Duration::from_secs(1)));
    }

    #[test]
    fn receiver_latency_clamp_blocks_i64_truncation_panic() {
        // Previously: latencyMax = 0x1_0000_0005 truncated to u32(5) < floor(1000) and panicked!
        let (lead, floor, ceiling) =
            clamp_receiver_lead_frames(4_410, Some(1_000), Some(4_294_967_301));
        assert_eq!(floor, 1_000);
        assert_eq!(ceiling, 441_000);
        assert_eq!(lead, 4_410);

        // Extreme negative/positive and inverted bounds never panic and stay within 0..=441_000.
        let (lead2, floor2, ceiling2) =
            clamp_receiver_lead_frames(4_410, Some(i64::MAX), Some(i64::MIN));
        assert_eq!((lead2, floor2, ceiling2), (441_000, 441_000, 441_000));

        let (lead3, floor3, ceiling3) =
            clamp_receiver_lead_frames(4_410, Some(50_000), Some(10_000));
        assert_eq!((lead3, floor3, ceiling3), (50_000, 50_000, 50_000));

        let (lead4, floor4, ceiling4) = clamp_receiver_lead_frames(4_410, Some(-100), None);
        assert_eq!((lead4, floor4, ceiling4), (4_410, 0, 88_200));
    }

    #[test]
    fn ap03_shk_plist_guard_zeroizes_shk_without_clone() {
        let mut req = Dictionary::new();
        req.insert("shk".into(), Value::Data(vec![0x5Au8; 32]));
        let mut wrapper = Dictionary::new();
        wrapper.insert("streams".into(), Value::Array(vec![Value::Dictionary(req)]));
        let mut guard = ShkPlistGuard(Value::Dictionary(wrapper));
        let encoded = ZeroizingVec(encode_plist(&guard.0).unwrap());
        assert!(!encoded.is_empty());
        zeroize_shk_in_value(&mut guard.0);
        let shk = guard
            .0
            .as_dictionary()
            .unwrap()
            .get("streams")
            .unwrap()
            .as_array()
            .unwrap()[0]
            .as_dictionary()
            .unwrap()
            .get("shk")
            .unwrap()
            .as_data()
            .unwrap();
        assert_eq!(shk, &[0u8; 32]);
        drop(guard);
        drop(encoded);
    }

    #[tokio::test]
    async fn ap18_generation_tagged_control_slot_and_prompt_handshake_cancel() {
        use tokio::net::TcpListener;

        // 1. Stale Gen 1 teardown must NEVER wipe Gen 2's SessionControl.
        let (tx2, _rx2) = watch::channel::<Option<u8>>(None);
        let slot = Arc::new(Mutex::new(Some((
            2u64,
            SessionControl {
                volume_tx: tx2,
                media_notify: Arc::new(Notify::new()),
            },
        ))));
        clear_control_if_generation(&slot, 1);
        assert!(
            lock_unpoison(&slot).as_ref().is_some_and(|(g, _)| *g == 2),
            "Gen 1 teardown must not clear Gen 2 SessionControl"
        );
        clear_control_if_generation(&slot, 2);
        assert!(lock_unpoison(&slot).is_none());

        // 2. Cancelled session exits immediately even while peer hangs during handshake RTSP wait.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _accept = tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.unwrap();
            // Intentionally hold socket open without replying to /pair-pin-start.
            tokio::time::sleep(Duration::from_secs(10)).await;
        });

        let (stop_tx, stop_rx) = watch::channel(false);
        let speaker = DiscoveredSpeaker {
            id: "hang.local".to_string(),
            name: "Hang".to_string(),
            address: addr.ip(),
            port: addr.port(),
            model: None,
            device_kind: super::super::AirPlayDeviceKind::Speaker,
        };
        let hooks = SessionHooks {
            on_connected: Arc::new(|_, _, _| Box::new(|out: &mut [f32]| out.fill(0.0))),
            on_volume_from_device: Arc::new(|_| {}),
            on_remote_command: Arc::new(|_| {}),
            read_now_playing: Arc::new(AirPlayNowPlaying::default),
        };
        let slot_c = Arc::clone(&slot);
        let task = tokio::spawn(async move {
            run_session(
                speaker,
                "02:00:00:00:00:01".to_string(),
                100,
                hooks,
                stop_rx,
                3,
                slot_c,
            )
            .await
        });

        tokio::time::sleep(Duration::from_millis(40)).await;
        let _ = stop_tx.send(true);
        let res = tokio::time::timeout(Duration::from_millis(500), task)
            .await
            .expect("cancelled handshake must terminate promptly, not wait 6s-20s")
            .unwrap();
        assert!(res.is_ok());
    }
}
