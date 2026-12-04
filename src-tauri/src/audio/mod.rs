pub mod airplay;
pub mod cipher;
mod engine;
pub mod eq;
mod http_source;
mod opus_decoder;
mod resolver;
pub(crate) mod smtc;
mod tracking;

use std::path::PathBuf;
use std::sync::{Condvar, Mutex, MutexGuard, WaitTimeoutResult};
use std::time::Duration;

pub use airplay::{AirPlayState, MAX_AIRPLAY_LATENCY_MS, MIN_AIRPLAY_LATENCY_MS};
pub use engine::{AudioEngineCallbacks, NativeAudioEngine};

#[inline]
pub(crate) fn lock_unpoison<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

#[inline]
pub(crate) fn wait_timeout_unpoison<'a, T>(
    cv: &Condvar,
    guard: MutexGuard<'a, T>,
    dur: Duration,
) -> (MutexGuard<'a, T>, WaitTimeoutResult) {
    cv.wait_timeout(guard, dur).unwrap_or_else(|e| e.into_inner())
}

/// Overwrites sensitive byte buffers with zeroes using volatile writes and a full compiler fence
/// so the compiler cannot optimize away clearing cryptographic key material or credentials.
#[inline(never)]
pub(crate) fn zeroize_bytes(buf: &mut [u8]) {
    for byte in buf.iter_mut() {
        // SAFETY: `byte` is a valid, aligned, exclusively borrowed `&mut u8`.
        unsafe {
            std::ptr::write_volatile(byte, 0);
        }
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// Constant-time byte-slice comparison for proofs and authentication tokens.
#[inline(never)]
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

/// Validates that `url` uses `https://` on default port 443 with no userinfo and a DNS hostname
/// (rejecting IPv4/IPv6 literals including loopback, private, and link-local addresses).
pub(crate) fn normalize_https_domain_host(url: &url::Url) -> Option<String> {
    if url.scheme() != "https" {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    if url.port_or_known_default() != Some(443) {
        return None;
    }
    match url.host()? {
        url::Host::Domain(host) if !host.is_empty() && !host.ends_with('.') => {
            Some(host.to_ascii_lowercase())
        }
        _ => None,
    }
}

/// Returns `true` iff `host_lower` is a strict subdomain of `suffix` (e.g. `rr1.googlevideo.com`
/// for `"googlevideo.com"`), rejecting bare apex domains, leading/trailing dots, and empty labels.
pub(crate) fn is_strict_subdomain(host_lower: &str, suffix: &str) -> bool {
    let Some(prefix) = host_lower.strip_suffix(suffix) else {
        return false;
    };
    let Some(prefix) = prefix.strip_suffix('.') else {
        return false;
    };
    !prefix.is_empty()
        && !prefix.starts_with('.')
        && !prefix.ends_with('.')
        && !prefix.contains("..")
}

/// Returns `true` iff `host_lower` equals `domain` or is a strict subdomain of `domain`.
pub(crate) fn is_same_or_subdomain(host_lower: &str, domain: &str) -> bool {
    host_lower == domain || is_strict_subdomain(host_lower, domain)
}

/// Strict allowlist for YouTube/YouTube Music audio stream URLs (`https://*.googlevideo.com`).
pub(crate) fn is_allowed_stream_url(raw: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw) else {
        return false;
    };
    let Some(host) = normalize_https_domain_host(&parsed) else {
        return false;
    };
    is_strict_subdomain(&host, "googlevideo.com")
}

/// Returns the app-private local data directory (`%LOCALAPPDATA%\MeloDesk`, falling back to
/// `%APPDATA%\MeloDesk` — never the shared system `%TEMP%` directory).
pub(crate) fn app_local_data_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        for var in ["LOCALAPPDATA", "APPDATA"] {
            if let Some(base) = std::env::var_os(var) {
                if !base.is_empty() {
                    return Some(PathBuf::from(base).join("MeloDesk"));
                }
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME") {
            if !xdg.is_empty() {
                return Some(PathBuf::from(xdg).join("MeloDesk"));
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            if !home.is_empty() {
                return Some(PathBuf::from(home).join(".local").join("share").join("MeloDesk"));
            }
        }
        None
    }
}
