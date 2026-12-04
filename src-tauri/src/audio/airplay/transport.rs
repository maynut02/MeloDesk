use crate::audio::{lock_unpoison, zeroize_bytes};
use chacha20poly1305::aead::{AeadInPlace, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use rand::Rng;
use std::io;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::ptp::{at_instant, PtpClock};
use super::ZeroizingKey;

pub const AIRPLAY_SAMPLE_RATE: u32 = 44_100;
pub const AIRPLAY_CHANNELS: usize = 2;
pub const RTP_FRAMES: usize = 352;
const PCM_BYTES: usize = RTP_FRAMES * 4;
const PACKET_BYTES: usize = 12 + PCM_BYTES + 16 + 8;
// 512 slots = ~4.09 s at 125.3 pkt/s (>2x MAX_AIRPLAY_LATENCY_MS), saving 740 KiB per session.
const HISTORY_SLOTS: usize = 512;
const HISTORY_MASK: usize = HISTORY_SLOTS - 1;
const MAX_RETRANSMIT_BURST: usize = 64;
const NTP_EPOCH_OFFSET_SECS: u64 = 2_208_988_800; // 1900-01-01 to 1970-01-01

pub type PcmPullFn = Box<dyn FnMut(&mut [f32]) + Send + 'static>;

struct RetransmitHistory {
    packets: Vec<[u8; PACKET_BYTES + 4]>,
    seqs: Vec<i32>,
}

impl RetransmitHistory {
    fn new() -> Self {
        Self {
            packets: vec![[0u8; PACKET_BYTES + 4]; HISTORY_SLOTS],
            seqs: vec![-1; HISTORY_SLOTS],
        }
    }
}

struct TransportShared {
    stop: AtomicBool,
    has_failure: AtomicBool,
    receiver: IpAddr,
    rtp_base: u32,
    frames_sent: AtomicU64,
    sequence: AtomicU16,
    timing_requests: AtomicU64,
    retransmitted: AtomicU64,
    signal_packets: AtomicU64,
    late_packets: AtomicU64,
    restarts: AtomicU64,
    history: Mutex<RetransmitHistory>,
    failure: Mutex<Option<String>>,
}

impl TransportShared {
    fn timestamp(&self) -> u32 {
        self.rtp_base
            .wrapping_add(self.frames_sent.load(Ordering::Relaxed) as u32)
    }

    fn set_failure(&self, msg: String) {
        let mut guard = lock_unpoison(&self.failure);
        if guard.is_none() {
            *guard = Some(msg);
            self.has_failure.store(true, Ordering::Release);
        }
    }
}

pub struct AirPlayTransport {
    shared: Arc<TransportShared>,
    timing_socket: UdpSocket,
    control_socket: UdpSocket,
    audio_socket: UdpSocket,
    timing_port: u16,
    control_port: u16,
    cipher_key: Option<ZeroizingKey>,
    lead_frames: u32,
    ssrc: u32,
    ptp: Option<Arc<PtpClock>>,
    timing_thread: Option<JoinHandle<()>>,
    control_thread: Option<JoinHandle<()>>,
    pump_thread: Option<JoinHandle<()>>,
}

impl AirPlayTransport {
    pub fn bind(local: IpAddr, receiver: IpAddr) -> io::Result<Self> {
        let timing_socket = bind_ephemeral_udp(local)?;
        let control_socket = bind_ephemeral_udp(local)?;
        let audio_socket = bind_ephemeral_udp(local)?;

        let timing_port = timing_socket.local_addr()?.port();
        let control_port = control_socket.local_addr()?.port();

        let mut rng = rand::thread_rng();
        let rtp_base: u32 = rng.gen_range(0..i32::MAX as u32);
        let sequence: u16 = rng.gen();

        let shared = Arc::new(TransportShared {
            stop: AtomicBool::new(false),
            has_failure: AtomicBool::new(false),
            receiver,
            rtp_base,
            frames_sent: AtomicU64::new(0),
            sequence: AtomicU16::new(sequence),
            timing_requests: AtomicU64::new(0),
            retransmitted: AtomicU64::new(0),
            signal_packets: AtomicU64::new(0),
            late_packets: AtomicU64::new(0),
            restarts: AtomicU64::new(0),
            history: Mutex::new(RetransmitHistory::new()),
            failure: Mutex::new(None),
        });

        let timing_clone = timing_socket.try_clone()?;
        let shared_t = Arc::clone(&shared);
        let timing_thread = std::thread::Builder::new()
            .name("ytm-airplay-timing".to_string())
            .spawn(move || run_timing_loop(shared_t, timing_clone))
            .ok();

        Ok(Self {
            shared,
            timing_socket,
            control_socket,
            audio_socket,
            timing_port,
            control_port,
            cipher_key: None,
            lead_frames: 4410,
            ssrc: 0,
            ptp: None,
            timing_thread,
            control_thread: None,
            pump_thread: None,
        })
    }

    pub fn timing_port(&self) -> u16 {
        self.timing_port
    }

    pub fn control_port(&self) -> u16 {
        self.control_port
    }

    pub fn sequence(&self) -> u16 {
        self.shared.sequence.load(Ordering::Relaxed)
    }

    pub fn timestamp(&self) -> u32 {
        self.shared.timestamp()
    }

    pub fn failure(&self) -> Option<String> {
        if !self.shared.has_failure.load(Ordering::Acquire) {
            return None;
        }
        lock_unpoison(&self.shared.failure).clone()
    }

    pub fn configure(
        &mut self,
        data_port: u16,
        control_port: u16,
        key: ZeroizingKey,
        lead_frames: u32,
        ssrc: u32,
        ptp: Option<Arc<PtpClock>>,
    ) -> io::Result<()> {
        self.lead_frames = lead_frames;
        self.ssrc = ssrc;
        self.ptp = ptp;
        self.cipher_key = Some(key);

        let receiver = self.shared.receiver;
        self.audio_socket
            .connect(SocketAddr::new(receiver, data_port))?;
        self.control_socket
            .connect(SocketAddr::new(receiver, control_port))?;

        let ctrl_clone = self.control_socket.try_clone()?;
        let shared_c = Arc::clone(&self.shared);
        self.control_thread = std::thread::Builder::new()
            .name("ytm-airplay-ctrl".to_string())
            .spawn(move || run_control_loop(shared_c, ctrl_clone))
            .ok();

        Ok(())
    }

    pub fn start(&mut self, pull_pcm: PcmPullFn) -> io::Result<()> {
        let key = self.cipher_key.take().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "AirPlay transport not configured")
        })?;
        let audio_sock = self.audio_socket.try_clone()?;
        let ctrl_sock = self.control_socket.try_clone()?;
        let shared = Arc::clone(&self.shared);
        let lead = self.lead_frames;
        let ssrc = self.ssrc;
        let ptp = self.ptp.clone();

        let handle = std::thread::Builder::new()
            .name("ytm-airplay-rtp".to_string())
            .spawn(move || {
                run_rtp_pump(shared, audio_sock, ctrl_sock, key, lead, ssrc, ptp, pull_pcm);
            })?;
        self.pump_thread = Some(handle);
        Ok(())
    }

    pub fn stats_summary(&self, timing_label: &str, lead_ms: u32, ptp_exchanges: i64) -> String {
        let packets = self.shared.frames_sent.load(Ordering::Relaxed) / RTP_FRAMES as u64;
        format!(
            "AirPlay AUDIO {timing_label} lead={lead_ms}ms packets={packets} signal={} ntp={} ptp={ptp_exchanges} retransmits={} late={} restarts={}",
            self.shared.signal_packets.load(Ordering::Relaxed),
            self.shared.timing_requests.load(Ordering::Relaxed),
            self.shared.retransmitted.load(Ordering::Relaxed),
            self.shared.late_packets.load(Ordering::Relaxed),
            self.shared.restarts.load(Ordering::Relaxed),
        )
    }

    pub fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        let _ = self.timing_socket.set_read_timeout(Some(Duration::from_millis(10)));
        let _ = self.control_socket.set_read_timeout(Some(Duration::from_millis(10)));
        if let Some(h) = self.pump_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.control_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.timing_thread.take() {
            let _ = h.join();
        }
        // Release Arc<PtpClock> promptly so UDP 319/320 can be rebound on reconnect.
        self.ptp = None;
    }
}

impl Drop for AirPlayTransport {
    fn drop(&mut self) {
        self.stop();
    }
}

fn bind_ephemeral_udp(local: IpAddr) -> io::Result<UdpSocket> {
    let sock = UdpSocket::bind(SocketAddr::new(local, 0))?;
    sock.set_read_timeout(Some(Duration::from_millis(150)))?;
    Ok(sock)
}

struct NtpOrigin {
    instant: Instant,
    ntp: u64,
}

fn ntp_origin() -> &'static NtpOrigin {
    static ORIGIN: OnceLock<NtpOrigin> = OnceLock::new();
    ORIGIN.get_or_init(|| {
        let dur = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let secs = dur.as_secs().wrapping_add(NTP_EPOCH_OFFSET_SECS);
        let frac = ((dur.subsec_nanos() as u64) << 32) / 1_000_000_000;
        NtpOrigin {
            instant: Instant::now(),
            ntp: (secs << 32) | frac,
        }
    })
}

/// Computes an NTP 32.32 fixed-point timestamp anchored to a monotonic `NtpOrigin`,
/// keeping `run_timing_loop` and `send_sync` immune to OS wall-clock steps.
fn ntp_at_instant(origin: &NtpOrigin, instant: Instant) -> u64 {
    let elapsed = instant.saturating_duration_since(origin.instant);
    let delta_secs = elapsed.as_secs();
    let delta_frac = ((elapsed.subsec_nanos() as u64) << 32) / 1_000_000_000;
    origin.ntp.wrapping_add((delta_secs << 32) | delta_frac)
}

fn now_ntp() -> u64 {
    ntp_at_instant(ntp_origin(), Instant::now())
}

#[inline]
fn frames_to_duration(frames: u64) -> Duration {
    let ns = (frames as u128 * 1_000_000_000u128) / AIRPLAY_SAMPLE_RATE as u128;
    Duration::new((ns / 1_000_000_000) as u64, (ns % 1_000_000_000) as u32)
}

fn run_timing_loop(shared: Arc<TransportShared>, socket: UdpSocket) {
    let mut input = [0u8; 128];
    let mut reply = [0u8; 32];
    while !shared.stop.load(Ordering::Acquire) {
        match socket.recv_from(&mut input) {
            Ok((size, from)) => {
                if size < 32 || from.ip() != shared.receiver || (input[1] & 127) != 0x52 {
                    continue;
                }
                shared.timing_requests.fetch_add(1, Ordering::Relaxed);
                let now = now_ntp();
                reply[0] = 0x80;
                reply[1] = 0xD3;
                reply[2..4].copy_from_slice(&7u16.to_be_bytes());
                reply[4..8].fill(0);
                reply[8..16].copy_from_slice(&input[24..32]);
                reply[16..24].copy_from_slice(&now.to_be_bytes());
                reply[24..32].copy_from_slice(&now.to_be_bytes());
                let _ = socket.send_to(&reply, from);
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
                ) => {}
            Err(e) => {
                if !shared.stop.load(Ordering::Acquire) {
                    shared.set_failure(format!("Timing socket error: {e}"));
                }
                break;
            }
        }
    }
}

fn run_control_loop(shared: Arc<TransportShared>, socket: UdpSocket) {
    let mut input = [0u8; 128];
    let mut resend = [0u8; PACKET_BYTES + 4];
    while !shared.stop.load(Ordering::Acquire) {
        match socket.recv(&mut input) {
            Ok(size) => {
                if size < 8 || (input[1] & 127) != 0x55 {
                    continue;
                }
                let first = u16::from_be_bytes([input[4], input[5]]);
                let count =
                    (u16::from_be_bytes([input[6], input[7]]) as usize).min(MAX_RETRANSMIT_BURST);
                for i in 0..count {
                    let seq = first.wrapping_add(i as u16);
                    let slot = (seq as usize) & HISTORY_MASK;
                    let found = {
                        let guard = lock_unpoison(&shared.history);
                        if guard.seqs[slot] == seq as i32 {
                            resend.copy_from_slice(&guard.packets[slot]);
                            true
                        } else {
                            false
                        }
                    };
                    if found {
                        let _ = socket.send(&resend);
                        shared.retransmitted.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
                ) => {}
            Err(e) => {
                if !shared.stop.load(Ordering::Acquire) {
                    shared.set_failure(format!("Control socket error: {e}"));
                }
                break;
            }
        }
    }
}

pub fn write_ptp_anchor(
    sync: &mut [u8],
    send_head: u32,
    early_frames: u32,
    lead: u32,
    timeline: i64,
    clock_id: u64,
) {
    let head = send_head.wrapping_sub(early_frames);
    sync[1] = 0xD7;
    sync[2..4].copy_from_slice(&6u16.to_be_bytes());
    sync[4..8].copy_from_slice(&head.wrapping_sub(lead).to_be_bytes());
    sync[8..16].copy_from_slice(&timeline.to_be_bytes());
    sync[16..20].copy_from_slice(&head.wrapping_sub(11_025).to_be_bytes());
    sync[20..28].copy_from_slice(&clock_id.to_be_bytes());
}

#[inline]
fn encode_pcm_be_i16(pcm_f32: &[f32], dst_be: &mut [u8]) -> bool {
    let mut non_zero: u16 = 0;
    for (&sample, dst) in pcm_f32.iter().zip(dst_be.as_chunks_mut::<2>().0) {
        let scaled = sample.clamp(-1.0, 1.0) * 32767.0;
        let s16 = (scaled + 0.5_f32.copysign(scaled)) as i16;
        non_zero |= s16 as u16;
        *dst = s16.to_be_bytes();
    }
    non_zero != 0
}

#[allow(clippy::too_many_arguments)]
fn run_rtp_pump(
    shared: Arc<TransportShared>,
    audio_sock: UdpSocket,
    control_sock: UdpSocket,
    key: ZeroizingKey,
    lead: u32,
    ssrc: u32,
    ptp: Option<Arc<PtpClock>>,
    mut pull_pcm: PcmPullFn,
) {
    let cipher = ChaCha20Poly1305::new(Key::from_slice(&*key));
    drop(key);
    let _mmcss = MmcssGuard::enter();
    let timer = HighResTimer::new();

    let mut pcm_f32 = [0.0f32; RTP_FRAMES * AIRPLAY_CHANNELS];
    let mut sync = [0u8; 28];
    // Single contiguous buffer: `[0..4]` is the retransmit prefix (0x80, 0xD6, seq),
    // `[4..]` is the RTP audio packet sent directly on the wire and archived in one copy.
    let mut retransmit_frame = [0u8; PACKET_BYTES + 4];
    retransmit_frame[0] = 0x80;
    retransmit_frame[1] = 0xD6;

    let start_instant = Instant::now();
    let mut frames_sent: u64 = 0;
    let mut next_sync: u64 = 0;
    let mut silent_frames: u64 = 0;
    let mut nonce_counter: u64 = 0;
    let mut sequence = shared.sequence.load(Ordering::Relaxed);

    // For short PTP leads (< 50 ms), deliver whole packets slightly early within a safe margin
    // while keeping PTP sync anchors locked to nominal presentation time.
    let advance_frames: u32 = if ptp.is_some() && lead < 2205 {
        (2205 - lead).min((RTP_FRAMES * 2) as u32)
    } else {
        0
    };
    let advance_dur = frames_to_duration(advance_frames as u64);
    let lead_dur = frames_to_duration(lead as u64);

    while !shared.stop.load(Ordering::Acquire) {
        let nominal_offset = frames_to_duration(frames_sent);
        let scheduled = start_instant + nominal_offset;
        let send_target = scheduled.checked_sub(advance_dur).unwrap_or(start_instant);
        let actual_now = Instant::now();

        if actual_now < send_target {
            let wait = send_target - actual_now;
            if wait > Duration::from_millis(50) {
                timer.wait(Duration::from_millis(50));
                continue;
            }
            timer.wait(wait);
            continue;
        }

        if actual_now.saturating_duration_since(scheduled) > Duration::from_millis(500) {
            shared.set_failure("Audio sender stalled; rebuilding timeline".to_string());
            break;
        }

        let actual_advance = scheduled.saturating_duration_since(actual_now);
        let early_frames = ((actual_advance.as_nanos() * AIRPLAY_SAMPLE_RATE as u128)
            / 1_000_000_000u128) as u32;

        // Pull 352 stereo f32 frames directly from NativeAudioEngine's DSP/crossfade/EQ callback
        // and encode big-endian PCM directly into `rtp_buf` (avoiding intermediate 1408B copy).
        pull_pcm(&mut pcm_f32);
        let seq_bytes = sequence.to_be_bytes();
        retransmit_frame[2..4].copy_from_slice(&seq_bytes);

        let rtp_buf = &mut retransmit_frame[4..];
        let has_signal = encode_pcm_be_i16(&pcm_f32, &mut rtp_buf[12..12 + PCM_BYTES]);

        if has_signal {
            shared.signal_packets.fetch_add(1, Ordering::Relaxed);
        }

        let mut restart = frames_sent == 0;
        if !has_signal {
            silent_frames += RTP_FRAMES as u64;
        } else {
            if silent_frames >= (AIRPLAY_SAMPLE_RATE as u64 * 6 / 5) && frames_sent > 0 {
                restart = true;
                shared.restarts.fetch_add(1, Ordering::Relaxed);
            }
            silent_frames = 0;
        }

        let rtp_ts = shared.rtp_base.wrapping_add(frames_sent as u32);
        if restart || frames_sent >= next_sync {
            send_sync(
                &control_sock,
                &mut sync,
                restart,
                ptp.as_deref(),
                rtp_ts,
                early_frames,
                lead,
                actual_now,
                scheduled,
            );
            next_sync = frames_sent + AIRPLAY_SAMPLE_RATE as u64;
        }

        rtp_buf[0] = 0x80;
        rtp_buf[1] = if restart { 0xE0 } else { 0x60 };
        rtp_buf[2..4].copy_from_slice(&seq_bytes);
        rtp_buf[4..8].copy_from_slice(&rtp_ts.to_be_bytes());
        rtp_buf[8..12].copy_from_slice(&ssrc.to_be_bytes());

        let Some(next_nonce) = nonce_counter.checked_add(1) else {
            shared.set_failure("AirPlay RTP nonce counter exhausted".to_string());
            break;
        };
        let mut nonce = [0u8; 12];
        nonce[4..12].copy_from_slice(&nonce_counter.to_le_bytes());
        nonce_counter = next_nonce;

        let (hdr, payload_and_tail) = rtp_buf.split_at_mut(12);
        let (payload, tail) = payload_and_tail.split_at_mut(PCM_BYTES);
        let tag = match cipher.encrypt_in_place_detached(
            Nonce::from_slice(&nonce),
            &hdr[4..12],
            payload,
        ) {
            Ok(t) => t,
            Err(_) => {
                // Fail closed: zeroize plaintext PCM and drop packet instead of transmitting unencrypted.
                zeroize_bytes(payload);
                log::error!("AirPlay RTP AEAD encryption failed; dropping audio packet");
                sequence = sequence.wrapping_add(1);
                shared.sequence.store(sequence, Ordering::Relaxed);
                frames_sent += RTP_FRAMES as u64;
                shared.frames_sent.store(frames_sent, Ordering::Relaxed);
                continue;
            }
        };
        tail[..16].copy_from_slice(tag.as_slice());
        tail[16..24].copy_from_slice(&nonce[4..12]);

        // Transmit UDP packet BEFORE locking retransmit history so transmit timing has zero mutex jitter.
        if let Err(err) = audio_sock.send(&retransmit_frame[4..]) {
            if !shared.stop.load(Ordering::Acquire) {
                shared.set_failure(format!("Audio UDP send failed: {err}"));
            }
            break;
        }

        let after_send = Instant::now();
        if after_send.saturating_duration_since(scheduled) >= lead_dur {
            shared.late_packets.fetch_add(1, Ordering::Relaxed);
        }

        {
            let slot = (sequence as usize) & HISTORY_MASK;
            let mut guard = lock_unpoison(&shared.history);
            guard.packets[slot].copy_from_slice(&retransmit_frame);
            guard.seqs[slot] = sequence as i32;
        }
        sequence = sequence.wrapping_add(1);
        shared.sequence.store(sequence, Ordering::Relaxed);

        frames_sent += RTP_FRAMES as u64;
        shared.frames_sent.store(frames_sent, Ordering::Relaxed);
    }
}

#[allow(clippy::too_many_arguments)]
fn send_sync(
    control_sock: &UdpSocket,
    sync: &mut [u8; 28],
    first: bool,
    ptp: Option<&PtpClock>,
    rtp_ts: u32,
    early_frames: u32,
    lead: u32,
    actual_now: Instant,
    scheduled: Instant,
) {
    sync[0] = if first { 0x90 } else { 0x80 };
    if let Some(clock) = ptp {
        let (clock_id, timeline) = clock.timeline(at_instant(actual_now));
        write_ptp_anchor(sync, rtp_ts, early_frames, lead, timeline, clock_id);
        let _ = control_sock.send(&sync[..28]);
        return;
    }
    sync[1] = 0xD4;
    sync[2..4].copy_from_slice(&7u16.to_be_bytes());
    sync[4..8].copy_from_slice(&rtp_ts.wrapping_sub(lead).to_be_bytes());
    let stamp = ntp_at_instant(ntp_origin(), scheduled);
    sync[8..16].copy_from_slice(&stamp.to_be_bytes());
    sync[16..20].copy_from_slice(&rtp_ts.to_be_bytes());
    let _ = control_sock.send(&sync[..20]);
}

#[cfg(windows)]
struct HighResTimer {
    handle: isize,
}

#[cfg(windows)]
impl HighResTimer {
    fn new() -> Self {
        const CREATE_WAITABLE_TIMER_HIGH_RESOLUTION: u32 = 2;
        const ACCESS: u32 = 0x0010_0002; // SYNCHRONIZE | TIMER_MODIFY_STATE
        #[link(name = "kernel32")]
        extern "system" {
            fn CreateWaitableTimerExW(
                attrs: *const std::ffi::c_void,
                name: *const u16,
                flags: u32,
                desired_access: u32,
            ) -> isize;
        }
        let handle = unsafe {
            CreateWaitableTimerExW(
                std::ptr::null(),
                std::ptr::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                ACCESS,
            )
        };
        Self { handle }
    }

    fn wait(&self, dur: Duration) {
        if self.handle == 0 || self.handle == -1 {
            std::thread::sleep(dur);
            return;
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn SetWaitableTimer(
                h_timer: isize,
                due_time: *const i64,
                period: i32,
                completion: *const std::ffi::c_void,
                arg: *const std::ffi::c_void,
                resume: i32,
            ) -> i32;
            fn WaitForSingleObject(h_handle: isize, ms: u32) -> u32;
        }
        let ticks_100ns = (dur.as_nanos() / 100).max(1) as i64;
        let due = -ticks_100ns;
        unsafe {
            if SetWaitableTimer(self.handle, &due, 0, std::ptr::null(), std::ptr::null(), 0) != 0 {
                let _ = WaitForSingleObject(self.handle, 0xFFFF_FFFF);
                return;
            }
        }
        std::thread::sleep(dur);
    }
}

#[cfg(windows)]
impl Drop for HighResTimer {
    fn drop(&mut self) {
        if self.handle != 0 && self.handle != -1 {
            #[link(name = "kernel32")]
            extern "system" {
                fn CloseHandle(h: isize) -> i32;
            }
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(not(windows))]
struct HighResTimer;

#[cfg(not(windows))]
impl HighResTimer {
    fn new() -> Self {
        Self
    }
    fn wait(&self, dur: Duration) {
        std::thread::sleep(dur);
    }
}

#[cfg(windows)]
struct MmcssGuard {
    handle: isize,
}

#[cfg(windows)]
impl MmcssGuard {
    fn enter() -> Self {
        #[link(name = "avrt")]
        extern "system" {
            fn AvSetMmThreadCharacteristicsW(task_name: *const u16, task_index: *mut u32) -> isize;
        }
        const AUDIO_TASK: [u16; 6] = [b'A' as u16, b'u' as u16, b'd' as u16, b'i' as u16, b'o' as u16, 0];
        let mut idx = 0u32;
        let handle = unsafe { AvSetMmThreadCharacteristicsW(AUDIO_TASK.as_ptr(), &mut idx) };
        Self { handle }
    }
}

#[cfg(windows)]
impl Drop for MmcssGuard {
    fn drop(&mut self) {
        if self.handle != 0 {
            #[link(name = "avrt")]
            extern "system" {
                fn AvRevertMmThreadCharacteristics(handle: isize) -> i32;
            }
            unsafe {
                let _ = AvRevertMmThreadCharacteristics(self.handle);
            }
        }
    }
}

#[cfg(not(windows))]
struct MmcssGuard;

#[cfg(not(windows))]
impl MmcssGuard {
    fn enter() -> Self {
        Self
    }
}

#[cfg(test)]
pub(crate) mod prop_bridge {
    use super::*;

    pub(crate) fn frames_to_duration(frames: u64) -> Duration {
        super::frames_to_duration(frames)
    }

    pub(crate) fn encode_pcm_be_i16(pcm_f32: &[f32], dst_be: &mut [u8]) -> bool {
        super::encode_pcm_be_i16(pcm_f32, dst_be)
    }

    pub(crate) fn ntp_monotonic_delta(base_ntp: u64, delta: Duration) -> (u64, u64) {
        let now = Instant::now();
        let origin = NtpOrigin {
            instant: now,
            ntp: base_ntp,
        };
        let t0 = super::ntp_at_instant(&origin, now);
        let t1 = super::ntp_at_instant(&origin, now + delta);
        (t0, t1)
    }

    pub(crate) fn retransmit_history_wrap_check(start_seq: u16, count: usize) -> Result<(), String> {
        let mut hist = RetransmitHistory::new();
        for i in 0..count {
            let seq = start_seq.wrapping_add(i as u16);
            let slot = (seq as usize) & HISTORY_MASK;
            hist.seqs[slot] = i32::from(seq);
            hist.packets[slot][0] = (seq & 0xff) as u8;
            hist.packets[slot][1] = (seq >> 8) as u8;
        }
        // Last min(count, HISTORY_SLOTS) entries must be retrievable verbatim across u16 wrap.
        let keep = count.min(HISTORY_SLOTS);
        for offset in (count - keep)..count {
            let seq = start_seq.wrapping_add(offset as u16);
            let slot = (seq as usize) & HISTORY_MASK;
            if hist.seqs[slot] != i32::from(seq)
                || hist.packets[slot][0] != (seq & 0xff) as u8
                || hist.packets[slot][1] != (seq >> 8) as u8
            {
                return Err(format!("AP-15: retransmit slot corrupted for seq {seq}"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn early_ptp_delivery_preserves_presentation_time_and_lead_across_rtp_wrap() {
        const HEAD: u32 = 500;
        const LEAD: u32 = 882;
        const EARLY: u32 = 1323;
        let mut normal = [0u8; 28];
        let mut advanced = [0u8; 28];
        write_ptp_anchor(&mut normal, HEAD, 0, LEAD, 1_000_000_000, 42);
        write_ptp_anchor(&mut advanced, HEAD, EARLY, LEAD, 970_000_000, 42);

        let play_at = |p: &[u8; 28]| -> i64 {
            let ts = i64::from_be_bytes(p[8..16].try_into().unwrap());
            let rtp = u32::from_be_bytes(p[4..8].try_into().unwrap());
            ts + (HEAD.wrapping_sub(rtp) as i64) * 1_000_000_000 / 44_100
        };
        let window = |p: &[u8; 28]| -> u32 {
            let rtp_next = u32::from_be_bytes(p[16..20].try_into().unwrap());
            let rtp_cur = u32::from_be_bytes(p[4..8].try_into().unwrap());
            rtp_next.wrapping_add(11_025).wrapping_sub(rtp_cur)
        };

        assert_eq!(play_at(&normal), 1_020_000_000);
        assert_eq!(play_at(&normal), play_at(&advanced));
        assert_eq!(window(&advanced), LEAD);
    }

    #[test]
    fn fast_pcm_be_i16_encoder_clamps_rounds_and_detects_silence() {
        let silent = [0.0f32, -0.0, f32::NAN, 0.0];
        let mut buf = [0xAAu8; 8];
        assert!(!encode_pcm_be_i16(&silent, &mut buf));
        assert_eq!(buf, [0u8; 8]);

        let samples = [-1.5f32, -1.0, -0.5, 0.0, 0.5, 1.0, 2.5];
        let mut out = [0u8; 14];
        assert!(encode_pcm_be_i16(&samples, &mut out));
        let decoded: Vec<i16> = out
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| i16::from_be_bytes(c))
            .collect();
        assert_eq!(decoded, vec![-32767, -32767, -16384, 0, 16384, 32767, 32767]);
    }

    #[test]
    fn ap14_pacer_frames_to_duration_avoids_u64_overflow_past_4_84_days() {
        // Exact AP-14 counterexample: packet #52,405,523 (frames_sent = 18_446_744_096) overflowed u64 * 1e9.
        let prev = frames_to_duration(18_446_744_096 - RTP_FRAMES as u64);
        let boundary = frames_to_duration(18_446_744_096);
        assert!(boundary > prev);
        assert_eq!(boundary.as_secs(), 418_293);
        // Must also stay panic-free at u64::MAX.
        let max_dur = frames_to_duration(u64::MAX);
        assert!(max_dur > boundary);
    }

    #[test]
    fn ap16b_ntp_monotonic_origin_stays_consistent_and_wraps_era0() {
        let t0 = Instant::now();
        let origin = NtpOrigin {
            instant: t0,
            ntp: (u32::MAX as u64) << 32,
        };
        assert_eq!(ntp_at_instant(&origin, t0), (u32::MAX as u64) << 32);
        // +5s crosses Era 0 cleanly and stays locked to Instant delta (immune to wall-clock steps).
        let t1 = t0 + Duration::from_secs(5);
        assert_eq!(ntp_at_instant(&origin, t1), 4u64 << 32);
    }
}
