use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{watch, Semaphore};

use super::rtsp::Wire;
use super::session::AirPlayRemoteCommand;
use super::{log_airplay, sanitize_log_field};
use crate::audio::constant_time_eq;

const MAX_CONCURRENT_DACP_HANDLERS: usize = 4;

/// Local DACP (`_dacp._tcp`) control server + Windows DNS-SD advertisement.
///
/// Advertises `iTunes_Ctrl_<dacp_id>._dacp._tcp.local` and handles HomePod HTTP callbacks:
/// - `GET /ctrl-int/1/{play,pause,playpause,stop,nextitem,previtem}`
/// - `GET /ctrl-int/1/setproperty?dmcp.device-volume=<db>`
pub struct DacpServer {
    port: u16,
    stop_tx: watch::Sender<bool>,
    task: Option<tokio::task::JoinHandle<()>>,
    #[cfg(windows)]
    advert: Option<win_dnssd_reg::DacpRegistration>,
}

impl DacpServer {
    pub async fn start(
        local_addr: IpAddr,
        receiver: IpAddr,
        dacp_id: String,
        active_remote: String,
        on_command: Arc<dyn Fn(AirPlayRemoteCommand) + Send + Sync>,
        on_volume_db: Arc<dyn Fn(f64) + Send + Sync>,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind(SocketAddr::new(local_addr, 0)).await?;
        let port = listener.local_addr()?.port();

        #[cfg(windows)]
        let advert = match local_addr {
            IpAddr::V4(ipv4) if !ipv4.is_loopback() => {
                let id_clone = dacp_id.clone();
                let res = tokio::task::spawn_blocking(move || {
                    win_dnssd_reg::DacpRegistration::register(&id_clone, ipv4, port)
                })
                .await;
                match res {
                    Ok(Ok(reg)) => {
                        log_airplay(&format!(
                            "DACP registered iTunes_Ctrl_{dacp_id}._dacp._tcp.local -> {ipv4}:{port}"
                        ));
                        Some(reg)
                    }
                    Ok(Err(err)) => {
                        log_airplay(&format!(
                            "DACP DNS-SD register failed (continuing with MediaRemote): {err}"
                        ));
                        None
                    }
                    Err(err) => {
                        log_airplay(&format!("DACP DNS-SD register task failed: {err}"));
                        None
                    }
                }
            }
            _ => None,
        };

        let (stop_tx, stop_rx) = watch::channel(false);
        let task = tokio::spawn(run_dacp_loop(
            listener,
            receiver,
            active_remote,
            on_command,
            on_volume_db,
            stop_rx,
        ));

        Ok(Self {
            port,
            stop_tx,
            task: Some(task),
            #[cfg(windows)]
            advert,
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub async fn stop(mut self) {
        let _ = self.stop_tx.send(true);
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
        #[cfg(windows)]
        if let Some(advert) = self.advert.take() {
            let _ = tokio::task::spawn_blocking(move || drop(advert)).await;
        }
    }
}

impl Drop for DacpServer {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(true);
        if let Some(task) = self.task.take() {
            task.abort();
        }
        #[cfg(windows)]
        {
            self.advert.take();
        }
    }
}

async fn run_dacp_loop(
    listener: TcpListener,
    receiver: IpAddr,
    active_remote: String,
    on_command: Arc<dyn Fn(AirPlayRemoteCommand) + Send + Sync>,
    on_volume_db: Arc<dyn Fn(f64) + Send + Sync>,
    mut stop_rx: watch::Receiver<bool>,
) {
    let sem = Arc::new(Semaphore::new(MAX_CONCURRENT_DACP_HANDLERS));
    let active_remote: Arc<str> = Arc::from(active_remote);

    loop {
        let accepted = tokio::select! {
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
                    break;
                }
                continue;
            }
            res = listener.accept() => res,
        };

        let (stream, peer) = match accepted {
            Ok(pair) => pair,
            Err(err) => {
                if *stop_rx.borrow() {
                    break;
                }
                log_airplay(&format!("DACP accept error (retrying): {err}"));
                tokio::select! {
                    _ = stop_rx.wait_for(|&stopped| stopped) => break,
                    _ = tokio::time::sleep(Duration::from_millis(50)) => continue,
                }
            }
        };

        if !receiver.is_unspecified() && peer.ip() != receiver {
            continue;
        }

        let Ok(permit) = Arc::clone(&sem).try_acquire_owned() else {
            continue;
        };

        let mut wire = match Wire::from_stream(stream) {
            Ok(w) => w,
            Err(_) => continue,
        };

        let token = Arc::clone(&active_remote);
        let on_cmd = Arc::clone(&on_command);
        let on_vol = Arc::clone(&on_volume_db);
        let mut conn_stop = stop_rx.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let work = tokio::time::timeout(
                Duration::from_secs(3),
                handle_dacp_connection(&mut wire, &token, &on_cmd, &on_vol),
            );
            tokio::select! {
                _ = work => {}
                _ = conn_stop.wait_for(|&stopped| stopped) => {}
            }
        });
    }
}

async fn handle_dacp_connection(
    wire: &mut Wire,
    active_remote: &str,
    on_command: &Arc<dyn Fn(AirPlayRemoteCommand) + Send + Sync>,
    on_volume_db: &Arc<dyn Fn(f64) + Send + Sync>,
) -> io::Result<()> {
    // DACP endpoints are bodyless GET requests; enforce `max_body = 0`.
    let request = wire.read_message_with_limit(0).await?;
    let mut parts = request.first_line.split(' ');
    let valid_line = match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(method), Some(target), Some(proto), None)
            if proto.starts_with("HTTP/1.")
                && proto.len() == 8
                && proto.as_bytes()[7].is_ascii_digit() =>
        {
            Some((method, target))
        }
        _ => None,
    };
    let token_ok = request
        .header("active-remote")
        .is_some_and(|hdr| constant_time_eq(hdr.as_bytes(), active_remote.as_bytes()));
    let Some((method, target)) = valid_line.filter(|_| token_ok) else {
        log_airplay(&format!(
            "DACP rejected ({}): {}",
            sanitize_log_field(request.header("active-remote").unwrap_or("missing"), 64),
            sanitize_log_field(&request.first_line, 96)
        ));
        wire.reply(&request, 403, None).await?;
        return Ok(());
    };

    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (target, ""),
    };

    const PREFIX: &str = "/ctrl-int/1/";
    let status = if method == "GET" {
        if let Some(action) = path.strip_prefix(PREFIX) {
            if action == "setproperty" {
                if let Some(db) = parse_dacp_volume(query) {
                    log_airplay(&format!("DACP volume -> {db:.2} dB"));
                    on_volume_db(db);
                    200
                } else {
                    404
                }
            } else if let Some(cmd) = AirPlayRemoteCommand::from_name(action) {
                log_airplay(&format!("DACP command -> {cmd:?}"));
                on_command(cmd);
                200
            } else {
                log_airplay(&format!(
                    "DACP unknown action: {}",
                    sanitize_log_field(target, 96)
                ));
                404
            }
        } else {
            404
        }
    } else {
        404
    };

    wire.reply(&request, status, None).await?;
    Ok(())
}

fn parse_dacp_volume(query: &str) -> Option<f64> {
    for (key, val) in url::form_urlencoded::parse(query.as_bytes()) {
        if key == "dmcp.device-volume" {
            if let Ok(db) = val.parse::<f64>() {
                if db.is_finite() {
                    return Some(db);
                }
            }
        }
    }
    None
}

#[cfg(windows)]
mod win_dnssd_reg {
    use super::super::discovery::win_dnssd::{
        CallbackWait, DnsServiceFreeInstance, DnsServiceInstance, DNS_QUERY_REQUEST_VERSION1,
        DNS_REQUEST_PENDING,
    };
    use super::super::to_wide;
    use std::ffi::c_void;
    use std::net::Ipv4Addr;
    use std::sync::Arc;
    use std::time::Duration;

    #[repr(C)]
    struct DnsServiceRegisterRequest {
        version: u32,
        interface_index: u32,
        service_instance: *mut DnsServiceInstance,
        callback: extern "system" fn(u32, *mut c_void, *mut DnsServiceInstance),
        query_context: *mut c_void,
        credentials: *mut c_void,
        unicast_enabled: i32,
    }

    #[link(name = "dnsapi")]
    extern "system" {
        fn DnsServiceConstructInstance(
            service_name: *const u16,
            host_name: *const u16,
            ip4: *const u32,
            ip6: *const c_void,
            port: u16,
            priority: u16,
            weight: u16,
            properties_count: u32,
            keys: *const *const u16,
            values: *const *const u16,
        ) -> *mut DnsServiceInstance;

        fn DnsServiceRegister(
            request: *const DnsServiceRegisterRequest,
            cancel: *mut usize,
        ) -> u32;

        fn DnsServiceDeRegister(
            request: *const DnsServiceRegisterRequest,
            cancel: *mut usize,
        ) -> u32;

        fn DnsServiceRegisterCancel(cancel: *mut usize) -> u32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetComputerNameExW(name_type: u32, buffer: *mut u16, size: *mut u32) -> i32;
    }

    fn local_hostname() -> String {
        // ComputerNameDnsHostname = 1
        let mut buf = [0u16; 256];
        let mut size = buf.len() as u32;
        let ok = unsafe { GetComputerNameExW(1, buf.as_mut_ptr(), &mut size) };
        if ok != 0 && size > 0 {
            let host = String::from_utf16_lossy(&buf[..size as usize]);
            let trimmed = host.trim().trim_end_matches('.');
            if !trimmed.is_empty() {
                return format!("{trimmed}.local");
            }
        }
        "melodesk.local".to_string()
    }

    extern "system" fn register_complete(
        status: u32,
        context: *mut c_void,
        instance: *mut DnsServiceInstance,
    ) {
        if !instance.is_null() {
            unsafe { DnsServiceFreeInstance(instance) };
        }
        if context.is_null() {
            return;
        }
        let wait = unsafe { Arc::from_raw(context.cast::<CallbackWait<u32>>()) };
        wait.complete(status);
    }

    pub(super) struct DacpRegistration {
        instance: *mut DnsServiceInstance,
    }

    // `DNS_SERVICE_INSTANCE` is an owned heap handle allocated by `DnsServiceConstructInstance`
    // and only passed to `DnsServiceDeRegister` / `DnsServiceFreeInstance` on Drop.
    unsafe impl Send for DacpRegistration {}
    unsafe impl Sync for DacpRegistration {}

    impl DacpRegistration {
        pub(super) fn register(dacp_id: &str, ipv4: Ipv4Addr, port: u16) -> Result<Self, String> {
            let service_name = to_wide(&format!("iTunes_Ctrl_{dacp_id}._dacp._tcp.local"));
            let host_name = to_wide(&local_hostname());
            let ip4_val = u32::from_ne_bytes(ipv4.octets());

            let keys_wide: Vec<Vec<u16>> = ["txtvers", "Ver", "DbId", "DvTy", "DvSv", "CtlN"]
                .iter()
                .map(|s| to_wide(s))
                .collect();
            let values_wide: Vec<Vec<u16>> =
                ["1", "131075", dacp_id, "iTunes", "2048", "MeloDesk"]
                    .iter()
                    .map(|s| to_wide(s))
                    .collect();
            let key_ptrs: Vec<*const u16> = keys_wide.iter().map(|v| v.as_ptr()).collect();
            let val_ptrs: Vec<*const u16> = values_wide.iter().map(|v| v.as_ptr()).collect();

            let instance = unsafe {
                DnsServiceConstructInstance(
                    service_name.as_ptr(),
                    host_name.as_ptr(),
                    &ip4_val,
                    std::ptr::null(),
                    port,
                    0,
                    0,
                    key_ptrs.len() as u32,
                    key_ptrs.as_ptr(),
                    val_ptrs.as_ptr(),
                )
            };
            if instance.is_null() {
                return Err("DnsServiceConstructInstance returned null".to_string());
            }

            let wait = CallbackWait::<u32>::new();
            let raw_ctx = Arc::into_raw(Arc::clone(&wait));
            let cancel_ptr = wait.cancel_ptr();
            let req = DnsServiceRegisterRequest {
                version: DNS_QUERY_REQUEST_VERSION1,
                interface_index: 0,
                service_instance: instance,
                callback: register_complete,
                query_context: raw_ctx as *mut c_void,
                credentials: std::ptr::null_mut(),
                unicast_enabled: 0,
            };

            let res = unsafe { DnsServiceRegister(&req, cancel_ptr) };
            if res != DNS_REQUEST_PENDING {
                unsafe {
                    drop(Arc::from_raw(raw_ctx));
                    DnsServiceFreeInstance(instance);
                }
                return Err(format!("DnsServiceRegister failed with code {res}"));
            }

            match wait.wait_timeout(Duration::from_secs(2)) {
                Some(0) => Ok(Self { instance }),
                Some(code) => {
                    unsafe { DnsServiceFreeInstance(instance) };
                    Err(format!("DnsServiceRegister callback returned status {code}"))
                }
                None => {
                    // Registration is slow; cancel and free `instance` ONLY after callback confirms
                    // completion so Windows RPC can never touch a freed instance or cancel handle.
                    let _ = unsafe { DnsServiceRegisterCancel(cancel_ptr) };
                    if wait.wait_timeout(Duration::from_secs(2)).is_some() {
                        unsafe { DnsServiceFreeInstance(instance) };
                    }
                    Err("DnsServiceRegister timed out".to_string())
                }
            }
        }
    }

    impl Drop for DacpRegistration {
        fn drop(&mut self) {
            if self.instance.is_null() {
                return;
            }
            let wait = CallbackWait::<u32>::new();
            let raw_ctx = Arc::into_raw(Arc::clone(&wait));
            let req = DnsServiceRegisterRequest {
                version: DNS_QUERY_REQUEST_VERSION1,
                interface_index: 0,
                service_instance: self.instance,
                callback: register_complete,
                query_context: raw_ctx as *mut c_void,
                credentials: std::ptr::null_mut(),
                unicast_enabled: 0,
            };
            let res = unsafe { DnsServiceDeRegister(&req, std::ptr::null_mut()) };
            let can_free = if res == DNS_REQUEST_PENDING {
                // Only free `self.instance` after the callback confirms completion (prefer leak over UAF).
                wait.wait_timeout(Duration::from_secs(2)).is_some()
            } else {
                unsafe { drop(Arc::from_raw(raw_ctx)) };
                true
            };
            if can_free {
                unsafe { DnsServiceFreeInstance(self.instance) };
            }
            self.instance = std::ptr::null_mut();
        }
    }
}

#[cfg(test)]
pub(crate) mod prop_bridge {
    use super::*;

    pub(crate) fn parse_dacp_volume(query: &str) -> Option<f64> {
        super::parse_dacp_volume(query)
    }

    pub(crate) fn parse_remote_action(action: &str) -> Option<AirPlayRemoteCommand> {
        AirPlayRemoteCommand::from_name(action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    #[test]
    fn parses_dacp_commands_and_volume() {
        assert_eq!(
            AirPlayRemoteCommand::from_name("play"),
            Some(AirPlayRemoteCommand::Play)
        );
        assert_eq!(
            AirPlayRemoteCommand::from_name("pause"),
            Some(AirPlayRemoteCommand::Pause)
        );
        assert_eq!(
            AirPlayRemoteCommand::from_name("playpause"),
            Some(AirPlayRemoteCommand::PlayPause)
        );
        assert_eq!(
            AirPlayRemoteCommand::from_name("stop"),
            Some(AirPlayRemoteCommand::Stop)
        );
        assert_eq!(
            AirPlayRemoteCommand::from_name("nextitem"),
            Some(AirPlayRemoteCommand::Next)
        );
        assert_eq!(
            AirPlayRemoteCommand::from_name("previtem"),
            Some(AirPlayRemoteCommand::Previous)
        );
        assert_eq!(AirPlayRemoteCommand::from_name("unknown"), None);

        assert_eq!(
            parse_dacp_volume("dmcp.device-volume=-18.50"),
            Some(-18.5)
        );
        assert_eq!(
            parse_dacp_volume("foo=bar&dmcp.device-volume=%2D24.15"),
            Some(-24.15)
        );
        assert_eq!(parse_dacp_volume("other=123"), None);
    }

    async fn start_test_dacp_server() -> (
        DacpServer,
        Arc<Mutex<Vec<AirPlayRemoteCommand>>>,
        Arc<Mutex<Vec<f64>>>,
    ) {
        let cmds = Arc::new(Mutex::new(Vec::<AirPlayRemoteCommand>::new()));
        let vols = Arc::new(Mutex::new(Vec::<f64>::new()));
        let cmds_c = Arc::clone(&cmds);
        let vols_c = Arc::clone(&vols);
        let server = DacpServer::start(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            "AABBCCDDEEFF0011".to_string(),
            "987654321".to_string(),
            Arc::new(move |c| cmds_c.lock().unwrap().push(c)),
            Arc::new(move |db| vols_c.lock().unwrap().push(db)),
        )
        .await
        .unwrap();
        (server, cmds, vols)
    }

    async fn send_raw_http(port: u16, req: &str) -> String {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut buf = vec![0u8; 512];
        let n = stream.read(&mut buf).await.unwrap();
        String::from_utf8_lossy(&buf[..n]).into_owned()
    }

    #[tokio::test]
    async fn dacp_server_dispatches_commands_volume_and_enforces_active_remote() {
        let (server, cmds, vols) = start_test_dacp_server().await;
        let port = server.port();

        // Missing or wrong Active-Remote -> 403 Forbidden
        let bad = send_raw_http(
            port,
            "GET /ctrl-int/1/playpause HTTP/1.1\r\nActive-Remote: 111\r\n\r\n",
        )
        .await;
        assert!(bad.starts_with("HTTP/1.1 403"), "got {bad}");

        // Valid playpause -> 200 OK
        let ok = send_raw_http(
            port,
            "GET /ctrl-int/1/playpause HTTP/1.1\r\nActive-Remote: 987654321\r\n\r\n",
        )
        .await;
        assert!(ok.starts_with("HTTP/1.1 200"), "got {ok}");

        // Valid nextitem -> 200 OK
        let ok_next = send_raw_http(
            port,
            "GET /ctrl-int/1/nextitem HTTP/1.1\r\nActive-Remote: 987654321\r\n\r\n",
        )
        .await;
        assert!(ok_next.starts_with("HTTP/1.1 200"), "got {ok_next}");

        // Valid device volume push -> 200 OK
        let ok_vol = send_raw_http(
            port,
            "GET /ctrl-int/1/setproperty?dmcp.device-volume=-22.5 HTTP/1.1\r\nActive-Remote: 987654321\r\n\r\n",
        )
        .await;
        assert!(ok_vol.starts_with("HTTP/1.1 200"), "got {ok_vol}");

        // Unknown action -> 404 Not Found
        let not_found = send_raw_http(
            port,
            "GET /ctrl-int/1/doesnotexist HTTP/1.1\r\nActive-Remote: 987654321\r\n\r\n",
        )
        .await;
        assert!(not_found.starts_with("HTTP/1.1 404"), "got {not_found}");

        server.stop().await;

        assert_eq!(
            *cmds.lock().unwrap(),
            vec![AirPlayRemoteCommand::PlayPause, AirPlayRemoteCommand::Next]
        );
        assert_eq!(*vols.lock().unwrap(), vec![-22.5]);
    }

    #[tokio::test]
    async fn dacp_rejects_nonzero_body_and_handles_concurrent_stalled_peer() {
        let (server, cmds, _vols) = start_test_dacp_server().await;
        let port = server.port();

        // Hold an idle/stalled connection open — must NOT block a concurrent valid DACP request.
        let _stalled = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();

        let ok = tokio::time::timeout(
            Duration::from_millis(800),
            send_raw_http(
                port,
                "GET /ctrl-int/1/pause HTTP/1.1\r\nActive-Remote: 987654321\r\n\r\n",
            ),
        )
        .await
        .expect("valid request must not stall behind idle connection");
        assert!(ok.starts_with("HTTP/1.1 200"), "got {ok}");

        // Non-zero Content-Length on GET must be rejected (connection closed without dispatch).
        let rejected = send_raw_http(
            port,
            "GET /ctrl-int/1/play HTTP/1.1\r\nActive-Remote: 987654321\r\nContent-Length: 4\r\n\r\nbody",
        )
        .await;
        assert!(
            rejected.is_empty(),
            "non-zero body GET must be rejected before dispatch, got {rejected:?}"
        );

        // Log sanitization strips CR/LF/ESC control bytes.
        let clean = sanitize_log_field("GET /ok\r\nInjected: 1\x1b[31m", 64);
        assert!(!clean.contains('\r') && !clean.contains('\n') && !clean.contains('\x1b'));

        server.stop().await;
        assert_eq!(*cmds.lock().unwrap(), vec![AirPlayRemoteCommand::Pause]);
    }

    #[tokio::test]
    async fn ap23_dacp_validates_http_version_and_strict_content_length() {
        let (server, cmds, _vols) = start_test_dacp_server().await;
        let port = server.port();

        // Invalid HTTP versions -> 403 Forbidden, command not dispatched.
        for bad_proto in ["HTTP/2.0", "RTSP/1.0", "HTTP/1.x", "BOGUS"] {
            let resp = send_raw_http(
                port,
                &format!("GET /ctrl-int/1/play {bad_proto}\r\nActive-Remote: 987654321\r\n\r\n"),
            )
            .await;
            assert!(
                resp.starts_with("HTTP/1.1 403") || resp.starts_with("RTSP/1.0 403"),
                "proto={bad_proto} got {resp:?}"
            );
        }

        // AP-09 strict Content-Length inherited by DACP: `-0` and obs-ws before colon rejected.
        for bad_hdr in ["Content-Length: -0", "Content-Length : 0"] {
            let resp = send_raw_http(
                port,
                &format!(
                    "GET /ctrl-int/1/play HTTP/1.1\r\nActive-Remote: 987654321\r\n{bad_hdr}\r\n\r\n"
                ),
            )
            .await;
            assert!(
                resp.is_empty(),
                "bad header {bad_hdr} must close before dispatch, got {resp:?}"
            );
        }

        // Valid HTTP/1.0 works cleanly.
        let ok = send_raw_http(
            port,
            "GET /ctrl-int/1/stop HTTP/1.0\r\nActive-Remote: 987654321\r\n\r\n",
        )
        .await;
        assert!(ok.starts_with("HTTP/1.1 200"), "got {ok:?}");

        server.stop().await;
        assert_eq!(*cmds.lock().unwrap(), vec![AirPlayRemoteCommand::Stop]);
    }

    #[cfg(windows)]
    #[test]
    fn windows_dnssd_registers_and_deregisters_dacp_service() {
        let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") else {
            return;
        };
        if sock.connect("192.0.2.1:80").is_err() {
            return;
        }
        let Ok(SocketAddr::V4(v4)) = sock.local_addr() else {
            return;
        };
        let ipv4 = *v4.ip();
        if ipv4.is_loopback() || ipv4.is_unspecified() {
            return;
        }
        let reg = win_dnssd_reg::DacpRegistration::register("0011223344556677", ipv4, 54321)
            .expect("Windows DnsServiceRegister should succeed for local LAN IPv4");
        drop(reg);
    }
}
