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

    /// B19 / B48: Randomized property test for `--wait-pid` CLI argument parsing across
    /// arbitrary surrounding flags, `--wait-pid N` vs `--wait-pid=N`, `u32` boundaries,
    /// negative/overflowing/non-numeric strings, and missing values.
    #[test]
    fn prop_b19_b48_parse_wait_pid_total_and_exact() {
        let mut state: u64 = 0x4D45_4C4F_4445_534B ^ 0x5741_4954_5049_4400;
        let mut next_u64 = || {
            state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };

        for trial in 0..500u32 {
            let prefix_len = (next_u64() % 5) as usize;
            let suffix_len = (next_u64() % 4) as usize;
            let mut args: Vec<String> = Vec::new();
            for i in 0..prefix_len {
                args.push(format!("--opt-{i}={}", next_u64() % 100));
            }
            let mode = next_u64() % 6;
            let expected = match mode {
                0 => {
                    let pid = if trial % 11 == 0 {
                        0
                    } else if trial % 13 == 0 {
                        u32::MAX
                    } else {
                        next_u64() as u32
                    };
                    args.push("--wait-pid".to_string());
                    args.push(pid.to_string());
                    Some(pid)
                }
                1 => {
                    let pid = if trial % 7 == 0 {
                        u32::MAX
                    } else {
                        next_u64() as u32
                    };
                    args.push(format!("--wait-pid={pid}"));
                    Some(pid)
                }
                2 => {
                    // Overflow beyond u32::MAX
                    let over = u64::from(u32::MAX) + 1 + (next_u64() % 10_000);
                    args.push(format!("--wait-pid={over}"));
                    None
                }
                3 => {
                    // Negative or non-numeric
                    let bad = if next_u64() & 1 == 0 {
                        format!("-{}", (next_u64() % 1000) + 1)
                    } else {
                        "123abc".to_string()
                    };
                    args.push("--wait-pid".to_string());
                    args.push(bad);
                    None
                }
                4 => {
                    // Trailing --wait-pid with missing value (no suffix)
                    args.push("--wait-pid".to_string());
                    assert_eq!(parse_wait_pid(args.into_iter()), None);
                    continue;
                }
                _ => {
                    // No --wait-pid flag at all (only lookalike flags)
                    args.push("--wait-pid-other=42".to_string());
                    None
                }
            };
            for i in 0..suffix_len {
                args.push(format!("--tail-{i}"));
            }
            assert_eq!(
                parse_wait_pid(args.clone().into_iter()),
                expected,
                "trial {trial}: mismatch for args={args:?}"
            );
        }
    }
}
