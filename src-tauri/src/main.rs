#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn parse_wait_pid<I>(mut args: I) -> Option<u32>
where
    I: Iterator<Item = String>,
{
    while let Some(arg) = args.next() {
        if arg == "--wait-pid" {
            return args.next().and_then(|v| v.parse::<u32>().ok());
        }
        if let Some(rest) = arg.strip_prefix("--wait-pid=") {
            return rest.parse::<u32>().ok();
        }
    }
    None
}

#[cfg(windows)]
fn wait_for_parent_exit(pid: u32, timeout_ms: u32) {
    use std::ffi::c_void;

    const SYNCHRONIZE: u32 = 0x0010_0000;

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> *mut c_void;
        fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    if pid == 0 || pid == std::process::id() {
        return;
    }
    unsafe {
        let handle = OpenProcess(SYNCHRONIZE, 0, pid);
        if !handle.is_null() {
            let _ = WaitForSingleObject(handle, timeout_ms);
            let _ = CloseHandle(handle);
        }
    }
}

#[cfg(not(windows))]
fn wait_for_parent_exit(_pid: u32, _timeout_ms: u32) {}

fn main() {
    if let Some(pid) = parse_wait_pid(std::env::args().skip(1)) {
        wait_for_parent_exit(pid, 10_000);
    }
    melodesk_lib::run()
}

#[cfg(test)]
mod tests {
    use super::parse_wait_pid;

    #[test]
    fn parse_wait_pid_extracts_valid_u32_and_ignores_invalid() {
        let parse = |xs: &[&str]| parse_wait_pid(xs.iter().map(|s| (*s).to_string()));
        assert_eq!(parse(&["--wait-pid", "1234"]), Some(1234));
        assert_eq!(parse(&["--foo", "--wait-pid=5678"]), Some(5678));
        assert_eq!(parse(&["--wait-pid", "not-a-pid"]), None);
        assert_eq!(parse(&["--wait-pid"]), None);
        assert_eq!(parse(&[]), None);
    }
}
