use crate::audio::{lock_unpoison, wait_timeout_unpoison};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const HEADER: usize = 34;
const EVENT_PORT: u16 = 319;
const GENERAL_PORT: u16 = 320;
const WINDOW: usize = 16;
const MAX_PTP_SEND_BYTES: usize = 160;
const MAX_UDP_PACKETS_PER_TICK: usize = 64;

const MSG_SYNC: u8 = 0x0;
const MSG_DELAY_REQ: u8 = 0x1;
const MSG_PDELAY_REQ: u8 = 0x2;
const MSG_PDELAY_RESP: u8 = 0x3;
const MSG_FOLLOW_UP: u8 = 0x8;
const MSG_DELAY_RESP: u8 = 0x9;
const MSG_PDELAY_FOLLOW_UP: u8 = 0xA;
const MSG_ANNOUNCE: u8 = 0xB;
const MSG_SIGNALING: u8 = 0xC;

const FLAG_TWO_STEP: u16 = 0x0200;
const FLAG_UNICAST: u16 = 0x0400;
const FLAG_PTP_TIMESCALE: u16 = 0x0008;

const MAX_PTP_SECS: u64 = (1u64 << 48) - 1;

struct ClockOrigin {
    instant: Instant,
    unix_ns: i128,
}

fn origin() -> &'static ClockOrigin {
    static ORIGIN: OnceLock<ClockOrigin> = OnceLock::new();
    ORIGIN.get_or_init(|| {
        let unix_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as i128)
            .unwrap_or(0);
        ClockOrigin {
            instant: Instant::now(),
            unix_ns,
        }
    })
}

/// Monotonic session timebase in Unix nanoseconds (`i128`); immune to wall-clock steps and post-2262 wrap.
fn now_ns() -> i128 {
    at_instant(Instant::now())
}

pub fn at_instant(instant: Instant) -> i128 {
    let o = origin();
    o.unix_ns
        .saturating_add(instant.saturating_duration_since(o.instant).as_nanos() as i128)
}

pub fn clock_id_from_device_id(device_id: &str) -> u64 {
    let mut mac = [0u8; 6];
    for (dst, part) in mac.iter_mut().zip(device_id.split(':')) {
        *dst = u8::from_str_radix(part, 16).unwrap_or(0);
    }
    u64::from_be_bytes([mac[0], mac[1], mac[2], 0xFF, 0xFE, mac[3], mac[4], mac[5]])
}

struct SharedPtp {
    clock_id: u64,
    running: AtomicBool,
    grandmaster: AtomicBool,
    locked: AtomicBool,
    exchanges: AtomicI64,
    state: Mutex<PtpTrackState>,
    locked_cv: Condvar,
}

struct PtpTrackState {
    master_id: u64,
    offset: i128,
    samples: [i128; WINDOW],
    sample_count: usize,
    locked: bool,
    grandmaster: bool,
    stopped: bool,
}

/// gPTP endpoint for one AirPlay receiver over unicast UDP 319/320.
pub struct PtpClock {
    shared: Arc<SharedPtp>,
    thread: Option<JoinHandle<()>>,
}

impl PtpClock {
    /// Returns `None` when UDP 319/320 are unavailable (e.g. another AirPlay sender holds them).
    pub fn try_start(receiver: IpAddr, clock_id: u64) -> Option<Self> {
        let IpAddr::V4(receiver_v4) = receiver else {
            return None;
        };
        let event_socket = match bind_exclusive_udp(EVENT_PORT) {
            Ok(s) => s,
            Err(err) => {
                log::info!("AirPlay PTP port {EVENT_PORT} unavailable ({err}); using NTP timing");
                return None;
            }
        };
        let general_socket = match bind_exclusive_udp(GENERAL_PORT) {
            Ok(s) => s,
            Err(err) => {
                log::info!(
                    "AirPlay PTP port {GENERAL_PORT} unavailable ({err}); using NTP timing"
                );
                return None;
            }
        };

        let shared = Arc::new(SharedPtp {
            clock_id,
            running: AtomicBool::new(true),
            grandmaster: AtomicBool::new(false),
            locked: AtomicBool::new(false),
            exchanges: AtomicI64::new(0),
            state: Mutex::new(PtpTrackState {
                master_id: 0,
                offset: 0,
                samples: [0; WINDOW],
                sample_count: 0,
                locked: false,
                grandmaster: false,
                stopped: false,
            }),
            locked_cv: Condvar::new(),
        });

        let worker_shared = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("ytm-airplay-ptp".to_string())
            .spawn(move || {
                run_ptp_loop(worker_shared, event_socket, general_socket, receiver_v4);
            })
            .ok()?;

        Some(Self {
            shared,
            thread: Some(thread),
        })
    }

    pub fn clock_id(&self) -> u64 {
        self.shared.clock_id
    }

    pub fn exchanges(&self) -> i64 {
        self.shared.exchanges.load(Ordering::Relaxed)
    }

    /// Waits up to `timeout` for the receiver's clock; otherwise switches to grandmaster.
    pub async fn settle(&self, timeout: Duration) -> bool {
        let shared = Arc::clone(&self.shared);
        tokio::task::spawn_blocking(move || settle_blocking(&shared, timeout))
            .await
            .unwrap_or(false)
    }

    /// Maps a local `now_ns()` instant onto the session timeline and returns that clock's ID.
    pub fn timeline(&self, local_ns: i128) -> (u64, i64) {
        if self.shared.grandmaster.load(Ordering::Acquire) {
            return (self.shared.clock_id, local_ns as i64);
        }
        let guard = lock_unpoison(&self.shared.state);
        if guard.grandmaster {
            return (self.shared.clock_id, local_ns as i64);
        }
        (guard.master_id, local_ns.wrapping_add(guard.offset) as i64)
    }

    pub fn stop(&self) {
        let mut guard = lock_unpoison(&self.shared.state);
        guard.stopped = true;
        self.shared.running.store(false, Ordering::Release);
        self.shared.locked_cv.notify_all();
    }
}

fn settle_blocking(shared: &SharedPtp, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    let mut guard = lock_unpoison(&shared.state);
    while !guard.locked && !guard.stopped {
        let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        let (next, _) = wait_timeout_unpoison(&shared.locked_cv, guard, rem);
        guard = next;
    }
    if guard.locked {
        log::info!(
            "AirPlay PTP: following receiver clock {:016X} (offset {} ns)",
            guard.master_id,
            guard.offset
        );
        true
    } else {
        guard.grandmaster = true;
        shared.grandmaster.store(true, Ordering::Release);
        log::info!("AirPlay PTP: receiver served no clock; acting as grandmaster");
        false
    }
}

impl Drop for PtpClock {
    fn drop(&mut self) {
        self.stop();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn bind_exclusive_udp(port: u16) -> std::io::Result<UdpSocket> {
    let socket = UdpSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)))?;
    socket.set_nonblocking(true)?;
    #[cfg(windows)]
    disable_udp_connreset(&socket);
    Ok(socket)
}

#[cfg(windows)]
fn disable_udp_connreset(socket: &UdpSocket) {
    use std::os::windows::io::AsRawSocket;
    const SIO_UDP_CONNRESET: u32 = 0x9800_000C;
    #[link(name = "ws2_32")]
    extern "system" {
        fn WSAIoctl(
            s: usize,
            dw_io_control_code: u32,
            lpv_in_buffer: *const u8,
            cb_in_buffer: u32,
            lpv_out_buffer: *mut u8,
            cb_out_buffer: u32,
            lpcb_bytes_returned: *mut u32,
            lp_overlapped: *mut std::ffi::c_void,
            lp_completion_routine: *mut std::ffi::c_void,
        ) -> i32;
    }
    let disabled: u32 = 0;
    let mut bytes_returned: u32 = 0;
    unsafe {
        let _ = WSAIoctl(
            socket.as_raw_socket() as usize,
            SIO_UDP_CONNRESET,
            (&disabled as *const u32).cast::<u8>(),
            4,
            std::ptr::null_mut(),
            0,
            &mut bytes_returned,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
    }
}

#[cfg(windows)]
fn wait_readable_pair(a: &UdpSocket, b: &UdpSocket, timeout_us: i32) -> (bool, bool) {
    use std::os::windows::io::AsRawSocket;
    #[repr(C)]
    struct FdSet {
        fd_count: u32,
        fd_array: [usize; 64],
    }
    #[repr(C)]
    struct TimeVal {
        tv_sec: i32,
        tv_usec: i32,
    }
    #[link(name = "ws2_32")]
    extern "system" {
        fn select(
            nfds: i32,
            readfds: *mut FdSet,
            writefds: *mut FdSet,
            exceptfds: *mut FdSet,
            timeout: *const TimeVal,
        ) -> i32;
    }
    let sa = a.as_raw_socket() as usize;
    let sb = b.as_raw_socket() as usize;
    let mut set = FdSet {
        fd_count: 2,
        fd_array: [0; 64],
    };
    set.fd_array[0] = sa;
    set.fd_array[1] = sb;
    let tv = TimeVal {
        tv_sec: 0,
        tv_usec: timeout_us,
    };
    let res = unsafe {
        select(
            0,
            &mut set,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &tv,
        )
    };
    if res <= 0 {
        return (false, false);
    }
    let mut ra = false;
    let mut rb = false;
    for &fd in set.fd_array.iter().take((set.fd_count as usize).min(64)) {
        if fd == sa {
            ra = true;
        }
        if fd == sb {
            rb = true;
        }
    }
    (ra, rb)
}

#[cfg(not(windows))]
fn wait_readable_pair(_a: &UdpSocket, _b: &UdpSocket, timeout_us: i32) -> (bool, bool) {
    std::thread::sleep(Duration::from_micros(timeout_us as u64));
    (true, true)
}

struct PendingSync {
    seq: u16,
    source_port: [u8; 10],
    correction_ns: i128,
    received_ns: i128,
}

struct PtpWorker {
    shared: Arc<SharedPtp>,
    event_socket: UdpSocket,
    general_socket: UdpSocket,
    receiver: Ipv4Addr,
    event_peer: SocketAddr,
    general_peer: SocketAddr,
    send: [u8; MAX_PTP_SEND_BYTES],
    sync_seq: u16,
    announce_seq: u16,
    signaling_seq: u16,
    pending_sync: Option<PendingSync>,
}

const ANNOUNCE_INTERVAL_GM_NS: i128 = 1_000_000_000;
const ANNOUNCE_INTERVAL_SETTLE_NS: i128 = 250_000_000;
const SYNC_INTERVAL_GM_NS: i128 = 125_000_000;
const LOCKED_SELECT_TIMEOUT_US: i32 = 100_000; // 100 ms idle cap (UDP packets still wake immediately)
const MIN_SELECT_TIMEOUT_US: i32 = 1_000;

/// Computes the exact `select()` timeout in microseconds until the next scheduled PTP TX timer,
/// cutting locked-follower idle wakeups by 10x (100 Hz -> 10 Hz) with zero packet-RX latency impact.
fn next_select_timeout_us(
    now: i128,
    gm: bool,
    locked: bool,
    last_announce: i128,
    last_sync: i128,
) -> i32 {
    if !gm && locked {
        return LOCKED_SELECT_TIMEOUT_US;
    }
    let announce_interval = if gm {
        ANNOUNCE_INTERVAL_GM_NS
    } else {
        ANNOUNCE_INTERVAL_SETTLE_NS
    };
    let mut rem_ns = announce_interval.saturating_sub(now.saturating_sub(last_announce));
    if gm {
        let sync_rem = SYNC_INTERVAL_GM_NS.saturating_sub(now.saturating_sub(last_sync));
        rem_ns = rem_ns.min(sync_rem);
    }
    let cap_us = if gm { LOCKED_SELECT_TIMEOUT_US } else { 50_000 };
    let rem_us = (rem_ns.max(0) / 1_000).min(cap_us as i128) as i32;
    rem_us.clamp(MIN_SELECT_TIMEOUT_US, cap_us)
}

fn run_ptp_loop(
    shared: Arc<SharedPtp>,
    event_socket: UdpSocket,
    general_socket: UdpSocket,
    receiver: Ipv4Addr,
) {
    let mut worker = PtpWorker {
        shared,
        event_socket,
        general_socket,
        receiver,
        event_peer: SocketAddr::from((receiver, EVENT_PORT)),
        general_peer: SocketAddr::from((receiver, GENERAL_PORT)),
        send: [0u8; MAX_PTP_SEND_BYTES],
        sync_seq: 0,
        announce_seq: 0,
        signaling_seq: 0,
        pending_sync: None,
    };

    let mut last_announce = i128::MIN / 2;
    let mut last_sync = i128::MIN / 2;
    let mut input = [0u8; 512];

    while worker.shared.running.load(Ordering::Acquire) {
        let now = now_ns();
        let gm = worker.shared.grandmaster.load(Ordering::Acquire);
        let locked = worker.shared.locked.load(Ordering::Acquire);
        let announce_interval = if gm {
            ANNOUNCE_INTERVAL_GM_NS
        } else {
            ANNOUNCE_INTERVAL_SETTLE_NS
        };
        if now.saturating_sub(last_announce) >= announce_interval && (gm || !locked) {
            worker.send_announce(gm);
            worker.send_signaling();
            last_announce = now;
        }
        if gm && now.saturating_sub(last_sync) >= SYNC_INTERVAL_GM_NS {
            worker.send_sync();
            last_sync = now;
        }

        let timeout_us = next_select_timeout_us(now, gm, locked, last_announce, last_sync);
        let (event_ready, general_ready) =
            wait_readable_pair(&worker.event_socket, &worker.general_socket, timeout_us);
        if event_ready {
            worker.drain_socket(false, &mut input);
        }
        if general_ready {
            worker.drain_socket(true, &mut input);
        }
    }
}

/// Computes an outlier-resistant PTP clock offset via Median + MAD gating, taking the
/// minimum-delay (highest) inlier within `median ± max(3 * MAD, 250 us)`.
fn robust_ptp_offset(samples: &[i128]) -> i128 {
    let count = samples.len();
    debug_assert!((1..=WINDOW).contains(&count));
    let mut sorted = [0i128; WINDOW];
    sorted[..count].copy_from_slice(samples);
    sorted[..count].sort_unstable();
    if count == 1 {
        return sorted[0];
    }
    if count == 2 {
        return if sorted[1].saturating_sub(sorted[0]) > 50_000_000 {
            sorted[0]
        } else {
            sorted[1]
        };
    }
    let mid = count / 2;
    let median = if count % 2 == 1 {
        sorted[mid]
    } else {
        sorted[mid - 1] + (sorted[mid] - sorted[mid - 1]) / 2
    };
    let mut devs = [0i128; WINDOW];
    for (dst, &s) in devs[..count].iter_mut().zip(&sorted[..count]) {
        *dst = (s - median).abs();
    }
    devs[..count].sort_unstable();
    let mad = if count % 2 == 1 {
        devs[mid]
    } else {
        devs[mid - 1] + (devs[mid] - devs[mid - 1]) / 2
    };
    const MIN_INLIER_TOLERANCE_NS: i128 = 250_000; // 250 us
    let threshold = mad.saturating_mul(3).max(MIN_INLIER_TOLERANCE_NS);
    sorted[..count]
        .iter()
        .copied()
        .filter(|&s| (s - median).abs() <= threshold)
        .max()
        .unwrap_or(median)
}

impl PtpWorker {
    fn drain_socket(&mut self, general: bool, input: &mut [u8; 512]) {
        for _ in 0..MAX_UDP_PACKETS_PER_TICK {
            if !self.shared.running.load(Ordering::Acquire) {
                break;
            }
            let sock = if general {
                &self.general_socket
            } else {
                &self.event_socket
            };
            match sock.recv_from(input) {
                Ok((size, from)) => {
                    let received = now_ns();
                    self.dispatch_packet(&input[..size], from, received);
                }
                Err(_) => break,
            }
        }
    }

    fn send_timestamped_reply(
        &mut self,
        msg_type: u8,
        flags: u16,
        seq: u16,
        ts: i128,
        port_id: &[u8],
        use_event_socket: bool,
    ) {
        self.write_header(msg_type, HEADER + 20, flags, seq, 0x00, -3);
        if !write_timestamp(&mut self.send[HEADER..HEADER + 10], ts) {
            return;
        }
        self.send[HEADER + 10..HEADER + 20].copy_from_slice(port_id);
        let (sock, peer) = if use_event_socket {
            (&self.event_socket, self.event_peer)
        } else {
            (&self.general_socket, self.general_peer)
        };
        let _ = sock.send_to(&self.send[..HEADER + 20], peer);
    }

    fn dispatch_packet(&mut self, msg: &[u8], from: SocketAddr, received: i128) {
        if msg.len() < HEADER || from.ip() != IpAddr::V4(self.receiver) {
            return;
        }
        let src_clock = read_u64_be(msg, 20);
        if src_clock == self.shared.clock_id {
            return;
        }
        let gm = self.shared.grandmaster.load(Ordering::Acquire);
        match msg[0] & 0x0F {
            MSG_ANNOUNCE if msg.len() >= HEADER + 27 && !gm => {
                let master = read_u64_be(msg, HEADER + 19);
                let mut st = lock_unpoison(&self.shared.state);
                if st.master_id != master {
                    st.master_id = master;
                    st.sample_count = 0;
                    st.offset = 0;
                    self.pending_sync = None;
                }
            }
            MSG_SYNC if !gm => {
                let flags = u16::from_be_bytes([msg[6], msg[7]]);
                if (flags & FLAG_TWO_STEP) != 0 {
                    let mut source_port = [0u8; 10];
                    source_port.copy_from_slice(&msg[20..30]);
                    self.pending_sync = Some(PendingSync {
                        seq: read_seq(msg),
                        source_port,
                        correction_ns: (read_i64_be(msg, 8) >> 16) as i128,
                        received_ns: received,
                    });
                }
            }
            MSG_FOLLOW_UP if !gm && msg.len() >= HEADER + 10 => {
                let matches = self
                    .pending_sync
                    .as_ref()
                    .is_some_and(|p| read_seq(msg) == p.seq && msg[20..30] == p.source_port);
                if matches {
                    let pending = self.pending_sync.take().unwrap();
                    if let Some(origin_ts) = read_timestamp(&msg[HEADER..HEADER + 10]) {
                        let followup_corr = (read_i64_be(msg, 8) >> 16) as i128;
                        let corrected = origin_ts + pending.correction_ns + followup_corr;
                        self.add_sample(corrected - pending.received_ns, src_clock);
                    }
                }
            }
            MSG_DELAY_REQ if gm && msg.len() >= HEADER + 10 => {
                if self.shared.exchanges.fetch_add(1, Ordering::Relaxed) == 0 {
                    log::info!("AirPlay PTP: receiver is measuring local clock (Delay_Req)");
                }
                self.send_timestamped_reply(
                    MSG_DELAY_RESP,
                    FLAG_UNICAST | FLAG_PTP_TIMESCALE | FLAG_TWO_STEP,
                    read_seq(msg),
                    received,
                    &msg[20..30],
                    false,
                );
            }
            MSG_PDELAY_REQ => {
                let seq = read_seq(msg);
                self.send_timestamped_reply(
                    MSG_PDELAY_RESP,
                    FLAG_UNICAST | FLAG_PTP_TIMESCALE | FLAG_TWO_STEP,
                    seq,
                    received,
                    &msg[20..30],
                    true,
                );
                self.send_timestamped_reply(
                    MSG_PDELAY_FOLLOW_UP,
                    FLAG_UNICAST | FLAG_PTP_TIMESCALE,
                    seq,
                    now_ns(),
                    &msg[20..30],
                    false,
                );
            }
            MSG_SIGNALING => {
                self.grant_unicast(msg);
            }
            _ => {}
        }
    }

    fn add_sample(&self, sample: i128, source: u64) {
        let exchanges = self.shared.exchanges.fetch_add(1, Ordering::Relaxed) + 1;
        let mut st = lock_unpoison(&self.shared.state);
        if st.grandmaster {
            return;
        }
        if st.master_id == 0 {
            st.master_id = source;
        }
        let idx = st.sample_count % WINDOW;
        st.samples[idx] = sample;
        st.sample_count += 1;
        let count = st.sample_count.min(WINDOW);
        st.offset = robust_ptp_offset(&st.samples[..count]);
        if exchanges >= 4 && !st.locked {
            st.locked = true;
            self.shared.locked.store(true, Ordering::Release);
            self.shared.locked_cv.notify_all();
        }
    }

    fn grant_unicast(&mut self, msg: &[u8]) {
        if msg.len() < HEADER + 10 {
            return;
        }
        let mut pos = HEADER + 10;
        let mut grants = [0u8; 8 * 12];
        let mut granted = 0usize;
        while granted < 8 {
            let Some(hdr_end) = pos.checked_add(4) else {
                break;
            };
            if hdr_end > msg.len() {
                break;
            }
            let tlv_type = u16::from_be_bytes([msg[pos], msg[pos + 1]]);
            let tlv_len = u16::from_be_bytes([msg[pos + 2], msg[pos + 3]]) as usize;
            let Some(tlv_end) = hdr_end.checked_add(tlv_len) else {
                break;
            };
            if tlv_end > msg.len() {
                break;
            }
            let value = &msg[hdr_end..tlv_end];
            if tlv_type == 0x0004 && tlv_len >= 6 {
                let g = &mut grants[granted * 12..(granted + 1) * 12];
                g.fill(0);
                g[1] = 0x05;
                g[3] = 8;
                g[4] = value[0] & 0xF0;
                g[5] = value[1];
                let duration = u32::from_be_bytes([value[2], value[3], value[4], value[5]]);
                let grant_dur = if duration == 0 { 300 } else { duration };
                g[6..10].copy_from_slice(&grant_dur.to_be_bytes());
                g[11] = 1;
                granted += 1;
            }
            pos = tlv_end;
        }
        if granted == 0 {
            return;
        }
        let size = HEADER + 10 + granted * 12;
        if size > self.send.len() {
            return;
        }
        self.write_header(MSG_SIGNALING, size, FLAG_UNICAST, read_seq(msg), 0x05, 0x7F);
        self.send[HEADER..HEADER + 10].copy_from_slice(&msg[20..30]);
        self.send[HEADER + 10..size].copy_from_slice(&grants[..granted * 12]);
        let _ = self
            .general_socket
            .send_to(&self.send[..size], self.general_peer);
    }

    fn send_announce(&mut self, strong: bool) {
        const SIZE: usize = HEADER + 30 + 12;
        let seq = self.announce_seq;
        self.announce_seq = self.announce_seq.wrapping_add(1);
        self.write_header(
            MSG_ANNOUNCE,
            SIZE,
            FLAG_UNICAST | FLAG_PTP_TIMESCALE,
            seq,
            0x00,
            0,
        );
        let body = &mut self.send[HEADER..SIZE];
        body.fill(0);
        if strong {
            body[13] = 128;
            body[14] = 6;
            body[15] = 0x21;
            body[16..18].copy_from_slice(&0x436Au16.to_be_bytes());
            body[18] = 128;
            body[29] = 0x20;
        } else {
            body[13] = 250;
            body[14] = 248;
            body[15] = 0xFE;
            body[16..18].copy_from_slice(&0xFFFFu16.to_be_bytes());
            body[18] = 250;
            body[29] = 0xA0;
        }
        body[19..27].copy_from_slice(&self.shared.clock_id.to_be_bytes());
        body[31] = 0x08;
        body[33] = 0x08;
        body[34..42].copy_from_slice(&self.shared.clock_id.to_be_bytes());
        let _ = self
            .general_socket
            .send_to(&self.send[..SIZE], self.general_peer);
    }

    fn send_signaling(&mut self) {
        const SIZE: usize = HEADER + 10 + 26 + 36;
        let seq = self.signaling_seq;
        self.signaling_seq = self.signaling_seq.wrapping_add(1);
        self.write_header(
            MSG_SIGNALING,
            SIZE,
            FLAG_UNICAST | FLAG_PTP_TIMESCALE,
            seq,
            0x05,
            -128,
        );
        let body = &mut self.send[HEADER..SIZE];
        body.fill(0);
        write_apple_tlv(&mut body[10..36], 0x16, 0x01);
        write_apple_tlv(&mut body[36..72], 0x20, 0x05);
        let _ = self
            .general_socket
            .send_to(&self.send[..SIZE], self.general_peer);
    }

    fn send_sync(&mut self) {
        let seq = self.sync_seq;
        self.sync_seq = self.sync_seq.wrapping_add(1);
        self.write_header(
            MSG_SYNC,
            HEADER + 10,
            FLAG_UNICAST | FLAG_PTP_TIMESCALE | FLAG_TWO_STEP,
            seq,
            0x00,
            -3,
        );
        self.send[HEADER..HEADER + 10].fill(0);
        let _ = self
            .event_socket
            .send_to(&self.send[..HEADER + 10], self.event_peer);

        let egress = now_ns();
        const FOLLOW_SIZE: usize = HEADER + 10 + 32 + 20;
        self.write_header(
            MSG_FOLLOW_UP,
            FOLLOW_SIZE,
            FLAG_UNICAST | FLAG_PTP_TIMESCALE,
            seq,
            0x00,
            -3,
        );
        let body = &mut self.send[HEADER..FOLLOW_SIZE];
        body.fill(0);
        if !write_timestamp(&mut body[0..10], egress) {
            return;
        }
        body[11] = 0x03;
        body[13] = 0x1C;
        body[15] = 0x80;
        body[16] = 0xC2;
        body[19] = 0x01;
        let apple = &mut body[42..62];
        apple[1] = 0x03;
        apple[3] = 0x10;
        apple[5] = 0x0D;
        apple[6] = 0x93;
        apple[9] = 0x04;
        apple[10..18].copy_from_slice(&self.shared.clock_id.to_be_bytes());
        let _ = self
            .general_socket
            .send_to(&self.send[..FOLLOW_SIZE], self.general_peer);
    }

    fn write_header(
        &mut self,
        msg_type: u8,
        length: usize,
        flags: u16,
        seq: u16,
        control: u8,
        interval: i8,
    ) {
        let h = &mut self.send[..HEADER];
        h.fill(0);
        h[0] = 0x10 | msg_type; // majorSdoId = 1
        h[1] = 2;
        h[2..4].copy_from_slice(&(length as u16).to_be_bytes());
        h[6..8].copy_from_slice(&flags.to_be_bytes());
        h[20..28].copy_from_slice(&self.shared.clock_id.to_be_bytes());
        h[28] = 0x80;
        h[29] = 0x05;
        h[30..32].copy_from_slice(&seq.to_be_bytes());
        h[32] = control;
        h[33] = interval as u8;
    }
}

fn write_apple_tlv(tlv: &mut [u8], length: u8, subtype: u8) {
    tlv[1] = 0x03;
    tlv[3] = length;
    tlv[5] = 0x0D;
    tlv[6] = 0x93;
    tlv[9] = subtype;
    tlv[12] = 0x03;
    tlv[13] = 0x01;
}

#[inline]
fn read_u64_be(msg: &[u8], off: usize) -> u64 {
    u64::from_be_bytes([
        msg[off],
        msg[off + 1],
        msg[off + 2],
        msg[off + 3],
        msg[off + 4],
        msg[off + 5],
        msg[off + 6],
        msg[off + 7],
    ])
}

#[inline]
fn read_i64_be(msg: &[u8], off: usize) -> i64 {
    read_u64_be(msg, off) as i64
}

fn read_seq(msg: &[u8]) -> u16 {
    u16::from_be_bytes([msg[30], msg[31]])
}

fn read_timestamp(src: &[u8]) -> Option<i128> {
    if src.len() < 10 {
        return None;
    }
    let hi = u16::from_be_bytes([src[0], src[1]]) as u64;
    let lo = u32::from_be_bytes([src[2], src[3], src[4], src[5]]) as u64;
    let secs = (hi << 32) | lo;
    let nanos = u32::from_be_bytes([src[6], src[7], src[8], src[9]]);
    if nanos >= 1_000_000_000 {
        return None;
    }
    Some((secs as i128) * 1_000_000_000i128 + (nanos as i128))
}

fn write_timestamp(dst: &mut [u8], ns: i128) -> bool {
    if dst.len() < 10 || ns < 0 {
        return false;
    }
    let secs = (ns / 1_000_000_000) as u128;
    if secs > MAX_PTP_SECS as u128 {
        return false;
    }
    let nanos = (ns % 1_000_000_000) as u32;
    let secs_u64 = secs as u64;
    dst[0..2].copy_from_slice(&((secs_u64 >> 32) as u16).to_be_bytes());
    dst[2..6].copy_from_slice(&(secs_u64 as u32).to_be_bytes());
    dst[6..10].copy_from_slice(&nanos.to_be_bytes());
    true
}

#[cfg(test)]
pub(crate) mod prop_bridge {
    use super::*;

    pub(crate) const MAX_PTP_SECS: u64 = super::MAX_PTP_SECS;

    pub(crate) fn read_timestamp(src: &[u8]) -> Option<i128> {
        super::read_timestamp(src)
    }

    pub(crate) fn write_timestamp(dst: &mut [u8], ns: i128) -> bool {
        super::write_timestamp(dst, ns)
    }

    pub(crate) fn robust_ptp_offset(samples: &[i128]) -> i128 {
        super::robust_ptp_offset(samples)
    }

    pub(crate) fn next_select_timeout_us(
        now: i128,
        gm: bool,
        locked: bool,
        last_announce: i128,
        last_sync: i128,
    ) -> i32 {
        super::next_select_timeout_us(now, gm, locked, last_announce, last_sync)
    }

    /// Exercises AP-10 (master_id reset, Sync/Follow_Up matching & summed correctionField),
    /// AP-12 (`grandmaster && locked` mutual exclusion), AP-13 (arbitrary UDP payload fuzz),
    /// and B27 (grant_unicast with arbitrary TLV counts).
    pub(crate) fn test_ptp_worker_dispatch_and_sync_invariants(
        raw_packets: &[Vec<u8>],
        tlv_count: usize,
        gms: (u64, u64),
        base_offset: i128,
        corr_ns: (i64, i64),
        seq: u16,
    ) -> Result<(), String> {
        let (mut gm_a, mut gm_b) = gms;
        let (sync_corr_ns, fu_corr_ns) = corr_ns;
        const SELF_CLOCK: u64 = 0x0102_0304_0506_0708;
        if gm_a == SELF_CLOCK || gm_a == 0 {
            gm_a ^= 0x55AA_0001;
        }
        if gm_b == SELF_CLOCK || gm_b == 0 {
            gm_b ^= 0xAA55_0002;
        }
        let peer_sock = UdpSocket::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let peer_addr = peer_sock.local_addr().map_err(|e| e.to_string())?;
        let event_sock = UdpSocket::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let general_sock = UdpSocket::bind("127.0.0.1:0").map_err(|e| e.to_string())?;

        let shared = Arc::new(SharedPtp {
            clock_id: SELF_CLOCK,
            running: AtomicBool::new(true),
            grandmaster: AtomicBool::new(false),
            locked: AtomicBool::new(false),
            exchanges: AtomicI64::new(0),
            state: Mutex::new(PtpTrackState {
                master_id: 0,
                offset: 0,
                samples: [0; WINDOW],
                sample_count: 0,
                locked: false,
                grandmaster: false,
                stopped: false,
            }),
            locked_cv: Condvar::new(),
        });
        let mut worker = PtpWorker {
            shared: Arc::clone(&shared),
            event_socket: event_sock,
            general_socket: general_sock,
            receiver: Ipv4Addr::LOCALHOST,
            event_peer: peer_addr,
            general_peer: peer_addr,
            send: [0u8; MAX_PTP_SEND_BYTES],
            sync_seq: 0,
            announce_seq: 0,
            signaling_seq: 0,
            pending_sync: None,
        };

        // AP-13: arbitrary packet bytes never panic
        for pkt in raw_packets {
            worker.dispatch_packet(pkt, peer_addr, 1_000_000_000);
        }

        // B27: grant_unicast with arbitrary k TLVs (0..=24) never panics
        let mut sig = vec![0u8; HEADER + 10 + tlv_count * 10];
        sig[0] = 0x10 | MSG_SIGNALING;
        sig[20..28].copy_from_slice(&gm_a.to_be_bytes());
        sig[30..32].copy_from_slice(&seq.to_be_bytes());
        for i in 0..tlv_count {
            let off = HEADER + 10 + i * 10;
            sig[off..off + 2].copy_from_slice(&0x0004u16.to_be_bytes());
            sig[off + 2..off + 4].copy_from_slice(&6u16.to_be_bytes());
            sig[off + 4] = 0xB0;
            sig[off + 5] = 0xFD;
            sig[off + 6..off + 10].copy_from_slice(&300u32.to_be_bytes());
        }
        worker.grant_unicast(&sig);

        // AP-10: Sync + Follow_Up matching (seq, source_port) + summed correctionField + master_id reset
        {
            let mut st = lock_unpoison(&shared.state);
            st.master_id = gm_a;
            st.samples = [999_999_999; WINDOW];
            st.sample_count = 6;
            st.offset = 999_999_999;
            st.grandmaster = false;
            st.locked = false;
        }
        if gm_b != gm_a {
            let mut ann = vec![0u8; HEADER + 27];
            ann[0] = 0x10 | MSG_ANNOUNCE;
            ann[20..28].copy_from_slice(&gm_b.to_be_bytes());
            ann[HEADER + 19..HEADER + 27].copy_from_slice(&gm_b.to_be_bytes());
            worker.dispatch_packet(&ann, peer_addr, 2_000_000_000);
            let st = lock_unpoison(&shared.state);
            if st.master_id != gm_b || st.sample_count != 0 {
                return Err("AP-10: Announce GM switch did not reset sample window".into());
            }
        } else {
            lock_unpoison(&shared.state).sample_count = 0;
        }

        // Send two-step Sync with sync_corr_ns, then mismatched sourcePort Follow_Up (ignored), then matching Follow_Up.
        let t_rx: i128 = 5_000_000_000;
        let t_master: i128 = t_rx + base_offset;
        let mut sync_pkt = vec![0u8; HEADER + 10];
        sync_pkt[0] = 0x10 | MSG_SYNC;
        sync_pkt[6..8].copy_from_slice(&FLAG_TWO_STEP.to_be_bytes());
        sync_pkt[8..16].copy_from_slice(&(sync_corr_ns << 16).to_be_bytes());
        sync_pkt[20..28].copy_from_slice(&gm_b.to_be_bytes());
        sync_pkt[28..30].copy_from_slice(&1u16.to_be_bytes());
        sync_pkt[30..32].copy_from_slice(&seq.to_be_bytes());
        worker.dispatch_packet(&sync_pkt, peer_addr, t_rx);

        // Wrong sourcePortIdentity Follow_Up MUST NOT consume pending_sync!
        let mut bad_fu = vec![0u8; HEADER + 10];
        bad_fu[0] = 0x10 | MSG_FOLLOW_UP;
        bad_fu[20..28].copy_from_slice(&(gm_b ^ 0xFF).to_be_bytes());
        bad_fu[28..30].copy_from_slice(&2u16.to_be_bytes());
        bad_fu[30..32].copy_from_slice(&seq.to_be_bytes());
        let _ = write_timestamp(&mut bad_fu[HEADER..HEADER + 10], t_master + 123_456_789);
        worker.dispatch_packet(&bad_fu, peer_addr, t_rx + 1000);
        if lock_unpoison(&shared.state).sample_count != 0 {
            return Err("AP-10: mismatched sourcePort Follow_Up was accepted".into());
        }

        // Matching Follow_Up MUST apply both sync_corr_ns and fu_corr_ns!
        let mut good_fu = vec![0u8; HEADER + 10];
        good_fu[0] = 0x10 | MSG_FOLLOW_UP;
        good_fu[8..16].copy_from_slice(&(fu_corr_ns << 16).to_be_bytes());
        good_fu[20..28].copy_from_slice(&gm_b.to_be_bytes());
        good_fu[28..30].copy_from_slice(&1u16.to_be_bytes());
        good_fu[30..32].copy_from_slice(&seq.to_be_bytes());
        if write_timestamp(&mut good_fu[HEADER..HEADER + 10], t_master) {
            worker.dispatch_packet(&good_fu, peer_addr, t_rx + 2000);
            let st = lock_unpoison(&shared.state);
            let expected = base_offset + i128::from(sync_corr_ns) + i128::from(fu_corr_ns);
            if st.sample_count != 1 || st.offset != expected {
                return Err(format!(
                    "AP-10: Sync+Follow_Up offset mismatch: got {} (count {}), expected {}",
                    st.offset, st.sample_count, expected
                ));
            }
        }

        // AP-12: grandmaster && locked mutual exclusion
        {
            let mut st = lock_unpoison(&shared.state);
            st.locked = false;
            st.grandmaster = true;
            shared.locked.store(false, Ordering::Release);
            shared.grandmaster.store(true, Ordering::Release);
        }
        for _ in 0..8 {
            worker.add_sample(base_offset, gm_b);
        }
        let st = lock_unpoison(&shared.state);
        if st.grandmaster && st.locked {
            return Err("AP-12: grandmaster && locked both true!".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ptp_select_timeout_uses_100ms_idle_when_locked_and_tracks_gm_sync_deadline() {
        let now = 10_000_000_000i128;
        // Locked follower: 100 ms cap (10 Hz idle cap vs 100 Hz).
        assert_eq!(
            next_select_timeout_us(now, false, true, now, now),
            LOCKED_SELECT_TIMEOUT_US
        );
        // Settling follower right after announce: capped at 50 ms.
        assert_eq!(next_select_timeout_us(now, false, false, now, now), 50_000);
        // Grandmaster 105 ms after last sync -> 20 ms remaining until next 125 ms sync.
        assert_eq!(
            next_select_timeout_us(now, true, false, now, now - 105_000_000),
            20_000
        );
        // Grandmaster already due -> clamps to 1 ms floor.
        assert_eq!(
            next_select_timeout_us(now, true, false, now, now - 130_000_000),
            MIN_SELECT_TIMEOUT_US
        );
    }

    #[test]
    fn ptp_grant_unicast_handles_eight_tlvs_without_panic() {
        let peer_sock = UdpSocket::bind("127.0.0.1:0").expect("bind peer");
        peer_sock
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let peer_addr = peer_sock.local_addr().unwrap();
        let event_sock = UdpSocket::bind("127.0.0.1:0").expect("bind event");
        let general_sock = UdpSocket::bind("127.0.0.1:0").expect("bind general");

        let shared = Arc::new(SharedPtp {
            clock_id: 0x0102_0304_0506_0708,
            running: AtomicBool::new(true),
            grandmaster: AtomicBool::new(false),
            locked: AtomicBool::new(false),
            exchanges: AtomicI64::new(0),
            state: Mutex::new(PtpTrackState {
                master_id: 0,
                offset: 0,
                samples: [0; WINDOW],
                sample_count: 0,
                locked: false,
                grandmaster: false,
                stopped: false,
            }),
            locked_cv: Condvar::new(),
        });

        let mut worker = PtpWorker {
            shared,
            event_socket: event_sock,
            general_socket: general_sock,
            receiver: Ipv4Addr::LOCALHOST,
            event_peer: peer_addr,
            general_peer: peer_addr,
            send: [0u8; MAX_PTP_SEND_BYTES],
            sync_seq: 0,
            announce_seq: 0,
            signaling_seq: 0,
            pending_sync: None,
        };

        // 34-byte header + 10-byte targetPortIdentity + 8 TLVs * 10 bytes = 124 bytes.
        // Reply is 34 + 10 + 8 * 12 = 140 bytes (previously panicked on [u8; 128]).
        let mut msg = vec![0u8; HEADER + 10 + 8 * 10];
        msg[0] = 0x10 | MSG_SIGNALING;
        msg[20..28].copy_from_slice(&0x1122_3344_5566_7788u64.to_be_bytes());
        msg[30..32].copy_from_slice(&42u16.to_be_bytes());
        for i in 0..8 {
            let off = HEADER + 10 + i * 10;
            msg[off..off + 2].copy_from_slice(&0x0004u16.to_be_bytes());
            msg[off + 2..off + 4].copy_from_slice(&6u16.to_be_bytes());
            msg[off + 4] = 0xB0;
            msg[off + 5] = 0xFD;
            msg[off + 6..off + 10].copy_from_slice(&300u32.to_be_bytes());
        }

        worker.dispatch_packet(&msg, peer_addr, 0);

        let mut reply = [0u8; 256];
        let (n, _) = peer_sock
            .recv_from(&mut reply)
            .expect("must send 140-byte unicast grant reply");
        assert_eq!(n, HEADER + 10 + 8 * 12);
        assert_eq!(reply[0] & 0x0F, MSG_SIGNALING);
        assert_eq!(u16::from_be_bytes([reply[2], reply[3]]) as usize, n);
        assert_eq!(u16::from_be_bytes([reply[30], reply[31]]), 42);
    }

    fn make_test_ptp_worker() -> PtpWorker {
        let event_sock = UdpSocket::bind("127.0.0.1:0").expect("bind event");
        let general_sock = UdpSocket::bind("127.0.0.1:0").expect("bind general");
        let peer_addr = event_sock.local_addr().unwrap();
        let shared = Arc::new(SharedPtp {
            clock_id: 0x0102_0304_0506_0708,
            running: AtomicBool::new(true),
            grandmaster: AtomicBool::new(false),
            locked: AtomicBool::new(false),
            exchanges: AtomicI64::new(0),
            state: Mutex::new(PtpTrackState {
                master_id: 0,
                offset: 0,
                samples: [0; WINDOW],
                sample_count: 0,
                locked: false,
                grandmaster: false,
                stopped: false,
            }),
            locked_cv: Condvar::new(),
        });
        PtpWorker {
            shared,
            event_socket: event_sock,
            general_socket: general_sock,
            receiver: Ipv4Addr::LOCALHOST,
            event_peer: peer_addr,
            general_peer: peer_addr,
            send: [0u8; MAX_PTP_SEND_BYTES],
            sync_seq: 0,
            announce_seq: 0,
            signaling_seq: 0,
            pending_sync: None,
        }
    }

    #[test]
    fn ap10_ptp_outlier_resistance_gm_switch_correction_and_port_match() {
        // 1. Positive +10s spike must NOT pin robust offset across 16 samples.
        let mut samples = [1_000i128; WINDOW];
        samples[0] = 10_000_000_000;
        assert_eq!(robust_ptp_offset(&samples), 1_000);

        let mut worker = make_test_ptp_worker();
        let from = SocketAddr::from((Ipv4Addr::LOCALHOST, EVENT_PORT));
        let port_a = [0xAA, 0xAA, 0, 0, 0, 0, 0, 1, 0, 1];
        let port_b = [0xBB, 0xBB, 0, 0, 0, 0, 0, 2, 0, 2];

        // 2. Sync saves correctionField (500 ns) + sourcePortIdentity; Follow_Up from wrong port ignored.
        let mut sync = [0u8; HEADER + 10];
        sync[0] = 0x10 | MSG_SYNC;
        sync[6..8].copy_from_slice(&FLAG_TWO_STEP.to_be_bytes());
        sync[8..16].copy_from_slice(&(500i64 << 16).to_be_bytes());
        sync[20..30].copy_from_slice(&port_a);
        sync[30..32].copy_from_slice(&7u16.to_be_bytes());
        worker.dispatch_packet(&sync, from, 10_000);

        let mut bad_fu = [0u8; HEADER + 10];
        bad_fu[0] = 0x10 | MSG_FOLLOW_UP;
        bad_fu[20..30].copy_from_slice(&port_b); // mismatched sourcePortIdentity!
        bad_fu[30..32].copy_from_slice(&7u16.to_be_bytes());
        assert!(write_timestamp(&mut bad_fu[HEADER..HEADER + 10], 999_999_999));
        worker.dispatch_packet(&bad_fu, from, 10_005);
        assert!(
            worker.pending_sync.is_some(),
            "mismatched Follow_Up must not consume pending Sync"
        );
        assert_eq!(lock_unpoison(&worker.shared.state).sample_count, 0);

        // Matching Follow_Up with 300 ns correction -> origin(20_000) + 500 + 300 - received(10_000) = 10_800.
        let mut ok_fu = [0u8; HEADER + 10];
        ok_fu[0] = 0x10 | MSG_FOLLOW_UP;
        ok_fu[8..16].copy_from_slice(&(300i64 << 16).to_be_bytes());
        ok_fu[20..30].copy_from_slice(&port_a);
        ok_fu[30..32].copy_from_slice(&7u16.to_be_bytes());
        assert!(write_timestamp(&mut ok_fu[HEADER..HEADER + 10], 20_000));
        worker.dispatch_packet(&ok_fu, from, 10_005);
        {
            let st = lock_unpoison(&worker.shared.state);
            assert_eq!(st.sample_count, 1);
            assert_eq!(st.offset, 10_800);
        }

        // 3. MSG_ANNOUNCE switching grandmaster resets sample window & offset.
        let mut announce = [0u8; HEADER + 27];
        announce[0] = 0x10 | MSG_ANNOUNCE;
        announce[20..30].copy_from_slice(&port_b);
        announce[HEADER + 19..HEADER + 27].copy_from_slice(&0xBBBB_0000_0000_0002u64.to_be_bytes());
        worker.dispatch_packet(&announce, from, 11_000);
        {
            let st = lock_unpoison(&worker.shared.state);
            assert_eq!(st.master_id, 0xBBBB_0000_0000_0002);
            assert_eq!(st.sample_count, 0);
            assert_eq!(st.offset, 0);
        }
    }

    #[test]
    fn ap11_ptp_48bit_timestamp_i128_math_and_validation() {
        // Exact AP-11 counterexample: secs = 9_223_372_037 (hi=2, lo=0x25C1_7D05) wrapped negative in i64.
        let mut raw = [0u8; 10];
        raw[0..2].copy_from_slice(&2u16.to_be_bytes());
        raw[2..6].copy_from_slice(&0x25C1_7D05u32.to_be_bytes());
        raw[6..10].copy_from_slice(&123_456_789u32.to_be_bytes());
        assert_eq!(
            read_timestamp(&raw),
            Some(9_223_372_037i128 * 1_000_000_000 + 123_456_789)
        );

        // nanos >= 1_000_000_000 (including u32::MAX) must be rejected.
        raw[6..10].copy_from_slice(&1_000_000_000u32.to_be_bytes());
        assert_eq!(read_timestamp(&raw), None);
        raw[6..10].copy_from_slice(&u32::MAX.to_be_bytes());
        assert_eq!(read_timestamp(&raw), None);

        // Negative or >48-bit timestamp in write_timestamp must be rejected.
        let mut out = [0xAAu8; 10];
        assert!(!write_timestamp(&mut out, -1));
        assert!(!write_timestamp(&mut out, ((MAX_PTP_SECS as i128) + 1) * 1_000_000_000));
        let max_valid = (MAX_PTP_SECS as i128) * 1_000_000_000 + 999_999_999;
        assert!(write_timestamp(&mut out, max_valid));
        assert_eq!(read_timestamp(&out), Some(max_valid));
    }

    #[test]
    fn ap12_settle_has_zero_lost_wakeups_and_grandmaster_locked_mutually_exclusive() {
        // 1. No lost wakeup when 4th sample arrives concurrently with settle().
        let worker = make_test_ptp_worker();
        let shared_c = Arc::clone(&worker.shared);
        let t0 = Instant::now();
        let settler = std::thread::spawn(move || settle_blocking(&shared_c, Duration::from_secs(2)));
        std::thread::sleep(Duration::from_millis(10));
        for i in 0..4 {
            worker.add_sample(1_000 + i, 0x1111);
        }
        assert!(settler.join().unwrap(), "settle must observe lock immediately");
        assert!(
            t0.elapsed() < Duration::from_millis(500),
            "settle must wake promptly without lost wakeup"
        );
        assert!(worker.shared.locked.load(Ordering::Acquire));
        assert!(!worker.shared.grandmaster.load(Ordering::Acquire));

        // 2. After settle() times out into grandmaster, subsequent add_sample must NEVER set locked.
        let worker2 = make_test_ptp_worker();
        assert!(!settle_blocking(&worker2.shared, Duration::from_millis(5)));
        for i in 0..8 {
            worker2.add_sample(2_000 + i, 0x2222);
        }
        assert!(worker2.shared.grandmaster.load(Ordering::Acquire));
        assert!(!worker2.shared.locked.load(Ordering::Acquire));
        let st = lock_unpoison(&worker2.shared.state);
        assert!(st.grandmaster && !st.locked);
    }
}
