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

struct ClockOrigin {
    instant: Instant,
    unix_ns: i64,
}

fn origin() -> &'static ClockOrigin {
    static ORIGIN: OnceLock<ClockOrigin> = OnceLock::new();
    ORIGIN.get_or_init(|| {
        let unix_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as i64)
            .unwrap_or(0);
        ClockOrigin {
            instant: Instant::now(),
            unix_ns,
        }
    })
}

/// Monotonic session timebase in Unix nanoseconds; immune to wall-clock steps.
fn now_ns() -> i64 {
    at_instant(Instant::now())
}

pub fn at_instant(instant: Instant) -> i64 {
    let o = origin();
    o.unix_ns
        .saturating_add(instant.saturating_duration_since(o.instant).as_nanos() as i64)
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
    offset: i64,
    samples: [i64; WINDOW],
    sample_count: usize,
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
        tokio::task::spawn_blocking(move || {
            let deadline = Instant::now() + timeout;
            let mut guard = lock_unpoison(&shared.state);
            while !shared.locked.load(Ordering::Acquire) && shared.running.load(Ordering::Acquire) {
                let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                    break;
                };
                let (next, _) = wait_timeout_unpoison(&shared.locked_cv, guard, rem);
                guard = next;
            }
            if shared.locked.load(Ordering::Acquire) {
                log::info!(
                    "AirPlay PTP: following receiver clock {:016X} (offset {} ns)",
                    guard.master_id,
                    guard.offset
                );
                true
            } else {
                shared.grandmaster.store(true, Ordering::Release);
                log::info!("AirPlay PTP: receiver served no clock; acting as grandmaster");
                false
            }
        })
        .await
        .unwrap_or(false)
    }

    /// Maps a local `now_ns()` instant onto the session timeline and returns that clock's ID.
    pub fn timeline(&self, local_ns: i64) -> (u64, i64) {
        if self.shared.grandmaster.load(Ordering::Acquire) {
            return (self.shared.clock_id, local_ns);
        }
        let guard = lock_unpoison(&self.shared.state);
        (guard.master_id, local_ns.wrapping_add(guard.offset))
    }

    pub fn stop(&self) {
        self.shared.running.store(false, Ordering::Release);
        self.shared.locked_cv.notify_all();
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
    for i in 0..(set.fd_count as usize).min(64) {
        if set.fd_array[i] == sa {
            ra = true;
        }
        if set.fd_array[i] == sb {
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
    pending_seq: u16,
    pending_received: i64,
}

const ANNOUNCE_INTERVAL_GM_NS: i64 = 1_000_000_000;
const ANNOUNCE_INTERVAL_SETTLE_NS: i64 = 250_000_000;
const SYNC_INTERVAL_GM_NS: i64 = 125_000_000;
const LOCKED_SELECT_TIMEOUT_US: i32 = 100_000; // 100 ms idle cap (UDP packets still wake immediately)
const MIN_SELECT_TIMEOUT_US: i32 = 1_000;

/// Computes the exact `select()` timeout in microseconds until the next scheduled PTP TX timer,
/// cutting locked-follower idle wakeups by 10x (100 Hz -> 10 Hz) with zero packet-RX latency impact.
fn next_select_timeout_us(
    now: i64,
    gm: bool,
    locked: bool,
    last_announce: i64,
    last_sync: i64,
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
    ((rem_ns.max(0) / 1_000) as i32).clamp(MIN_SELECT_TIMEOUT_US, cap_us)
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
        pending_seq: 0,
        pending_received: -1,
    };

    let mut last_announce = i64::MIN / 2;
    let mut last_sync = i64::MIN / 2;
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
            for _ in 0..MAX_UDP_PACKETS_PER_TICK {
                if !worker.shared.running.load(Ordering::Acquire) {
                    break;
                }
                match worker.event_socket.recv_from(&mut input) {
                    Ok((size, from)) => {
                        let received = now_ns();
                        worker.dispatch_packet(&input[..size], from, received);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(_) => break,
                }
            }
        }
        if general_ready {
            for _ in 0..MAX_UDP_PACKETS_PER_TICK {
                if !worker.shared.running.load(Ordering::Acquire) {
                    break;
                }
                match worker.general_socket.recv_from(&mut input) {
                    Ok((size, from)) => {
                        let received = now_ns();
                        worker.dispatch_packet(&input[..size], from, received);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(_) => break,
                }
            }
        }
    }
}

impl PtpWorker {
    fn dispatch_packet(&mut self, msg: &[u8], from: SocketAddr, received: i64) {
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
                lock_unpoison(&self.shared.state).master_id = master;
            }
            MSG_SYNC if !gm => {
                let flags = u16::from_be_bytes([msg[6], msg[7]]);
                if (flags & FLAG_TWO_STEP) != 0 {
                    self.pending_seq = read_seq(msg);
                    self.pending_received = received;
                }
            }
            MSG_FOLLOW_UP
                if !gm
                    && msg.len() >= HEADER + 10
                    && self.pending_received >= 0
                    && read_seq(msg) == self.pending_seq =>
            {
                let correction = read_i64_be(msg, 8) >> 16;
                let origin_ts = read_timestamp(&msg[HEADER..HEADER + 10]).wrapping_add(correction);
                self.add_sample(origin_ts.wrapping_sub(self.pending_received), src_clock);
                self.pending_received = -1;
            }
            MSG_DELAY_REQ if gm && msg.len() >= HEADER + 10 => {
                if self.shared.exchanges.fetch_add(1, Ordering::Relaxed) == 0 {
                    log::info!("AirPlay PTP: receiver is measuring local clock (Delay_Req)");
                }
                self.write_header(
                    MSG_DELAY_RESP,
                    HEADER + 20,
                    FLAG_UNICAST | FLAG_PTP_TIMESCALE | FLAG_TWO_STEP,
                    read_seq(msg),
                    0x00,
                    -3,
                );
                write_timestamp(&mut self.send[HEADER..HEADER + 10], received);
                self.send[HEADER + 10..HEADER + 20].copy_from_slice(&msg[20..30]);
                let _ = self
                    .general_socket
                    .send_to(&self.send[..HEADER + 20], self.general_peer);
            }
            MSG_PDELAY_REQ => {
                let seq = read_seq(msg);
                self.write_header(
                    MSG_PDELAY_RESP,
                    HEADER + 20,
                    FLAG_UNICAST | FLAG_PTP_TIMESCALE | FLAG_TWO_STEP,
                    seq,
                    0x00,
                    -3,
                );
                write_timestamp(&mut self.send[HEADER..HEADER + 10], received);
                self.send[HEADER + 10..HEADER + 20].copy_from_slice(&msg[20..30]);
                let _ = self
                    .event_socket
                    .send_to(&self.send[..HEADER + 20], self.event_peer);

                self.write_header(
                    MSG_PDELAY_FOLLOW_UP,
                    HEADER + 20,
                    FLAG_UNICAST | FLAG_PTP_TIMESCALE,
                    seq,
                    0x00,
                    -3,
                );
                write_timestamp(&mut self.send[HEADER..HEADER + 10], now_ns());
                self.send[HEADER + 10..HEADER + 20].copy_from_slice(&msg[20..30]);
                let _ = self
                    .general_socket
                    .send_to(&self.send[..HEADER + 20], self.general_peer);
            }
            MSG_SIGNALING => {
                self.grant_unicast(msg);
            }
            _ => {}
        }
    }

    fn add_sample(&self, sample: i64, source: u64) {
        {
            let mut st = lock_unpoison(&self.shared.state);
            if st.master_id == 0 {
                st.master_id = source;
            }
            let idx = st.sample_count % WINDOW;
            st.samples[idx] = sample;
            st.sample_count += 1;
            let count = st.sample_count.min(WINDOW);
            st.offset = st.samples[..count]
                .iter()
                .copied()
                .max()
                .unwrap_or(sample);
        }
        if self.shared.exchanges.fetch_add(1, Ordering::Relaxed) + 1 >= 4 {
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
        write_timestamp(&mut body[0..10], egress);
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

fn read_timestamp(src: &[u8]) -> i64 {
    let hi = u16::from_be_bytes([src[0], src[1]]) as i64;
    let lo = u32::from_be_bytes([src[2], src[3], src[4], src[5]]) as i64;
    let secs = (hi << 32) | lo;
    let nanos = u32::from_be_bytes([src[6], src[7], src[8], src[9]]) as i64;
    secs.wrapping_mul(1_000_000_000).wrapping_add(nanos)
}

fn write_timestamp(dst: &mut [u8], ns: i64) {
    let secs = ns.div_euclid(1_000_000_000);
    let nanos = ns.rem_euclid(1_000_000_000) as u32;
    dst[0..2].copy_from_slice(&((secs >> 32) as u16).to_be_bytes());
    dst[2..6].copy_from_slice(&(secs as u32).to_be_bytes());
    dst[6..10].copy_from_slice(&nanos.to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ptp_select_timeout_uses_100ms_idle_when_locked_and_tracks_gm_sync_deadline() {
        let now = 10_000_000_000i64;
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
            pending_seq: 0,
            pending_received: -1,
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
}
