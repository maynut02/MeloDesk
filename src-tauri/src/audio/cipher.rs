use crate::audio::{
    app_local_data_dir, constant_time_eq, normalize_https_domain_host, race_with_cancel,
    read_response_into_bounded, wait_atomic_cancel,
};
use rand::RngCore;
use regex::Regex;
use reqwest::header::{ACCEPT_LANGUAGE, COOKIE, USER_AGENT};
use rquickjs::context::EvalOptions;
use rquickjs::{CatchResultExt, Context, Function, Module, Runtime, WriteOptions};
use sha1::{Digest, Sha1};
use sha2::Sha256;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use url::Url;

const MUSIC_HOME_URL: &str = "https://music.youtube.com/";
const DESKTOP_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36";

const DEFAULT_CLIENT_VERSION: &str = "1.20261124.13.00";
const BOOTSTRAP_TTL: Duration = Duration::from_secs(30 * 60);
/// Keep the QuickJS runtime warm across active track playback (10 min idle cap) so song changes
/// and crossfade preloads hit the warm VM in ~13 µs instead of paying a ~309 ms reload every song.
/// Long pause/dispose explicitly calls `evict_idle_vm()` to reclaim RAM in tray/idle mode, and
/// cold wakes load precompiled QuickJS bytecode in ~35 ms.
const VM_IDLE_EVICT: Duration = Duration::from_secs(10 * 60);
const VM_LOAD_TIMEOUT: Duration = Duration::from_secs(5);
const VM_DECIPHER_TIMEOUT: Duration = Duration::from_secs(2);
const VM_THREAD_STACK_BYTES: usize = 8 * 1024 * 1024;
const VM_JS_MAX_STACK_BYTES: usize = 4 * 1024 * 1024;
const VM_JS_MEMORY_LIMIT_BYTES: usize = 128 * 1024 * 1024;
const MAX_BASE_JS_BYTES: usize = 8 * 1024 * 1024; // 8 MiB hard cap
const MAX_BYTECODE_BYTES: usize = 16 * 1024 * 1024; // 16 MiB hard cap
const MAX_MUSIC_HTML_BYTES: usize = 8 * 1024 * 1024; // 8 MiB hard cap
const BYTECODE_MAGIC: &[u8; 8] = b"MDQJSBC1";
const BYTECODE_VERSION_TAG: &[u8] = b"rquickjs-0.14.0-mod-v1";
const BYTECODE_HEADER_LEN: usize = 8 + 32 + 32 + 32; // magic + tag_hash + base_js_hash + payload_hash

/// Cached `music.youtube.com` web session bootstrap + player JS metadata.
#[derive(Debug, Clone)]
pub(crate) struct WebRemixSession {
    pub sapisid_hash: String,
    pub logged_in: bool,
    pub visitor_data: Option<String>,
    pub client_version: String,
    pub session_index: String,
    pub delegated_session_id: Option<String>,
    pub js_url: String,
    pub base_js_path: PathBuf,
    pub base_js_sha256: [u8; 32],
    pub signature_timestamp: Option<u64>,
    pub fetched_at: Instant,
}

/// Preserved public hook called on account switches in `lib.rs`.
pub fn invalidate_session_po_token() {}

/// Strips `alr=yes` (YouTube's MSE redirector parameter) so HTTP Range fetches receive direct media bytes.
fn strip_alr_param(raw_url: &str) -> String {
    if !raw_url.contains("alr=") {
        return raw_url.to_string();
    }
    let Ok(mut parsed) = Url::parse(raw_url) else {
        return raw_url.to_string();
    };
    if !parsed.query_pairs().any(|(k, _)| k == "alr") {
        return raw_url.to_string();
    }
    let filtered: Vec<(String, String)> = parsed
        .query_pairs()
        .filter(|(k, _)| k != "alr")
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    parsed.query_pairs_mut().clear().extend_pairs(filtered);
    parsed.into()
}

fn hash_short(input: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    hex::encode(&digest[..8])
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Parses and validates a player `base.js` URL using `Url::parse` / `Url::join` (never string
/// concatenation), requiring `https://`, no userinfo, host in `{music.youtube.com, www.youtube.com,
/// s.ytimg.com}`, and path starting with `/s/player/` and ending with `/base.js`.
pub(crate) fn resolve_and_validate_base_js_url(js_path: &str) -> Option<String> {
    let trimmed = js_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        Url::parse(trimmed).ok()?
    } else {
        let base = Url::parse(MUSIC_HOME_URL).ok()?;
        base.join(trimmed).ok()?
    };
    let host = normalize_https_domain_host(&parsed)?;
    if !matches!(
        host.as_str(),
        "music.youtube.com" | "www.youtube.com" | "s.ytimg.com"
    ) {
        return None;
    }
    let path = parsed.path();
    if !path.starts_with("/s/player/") || !path.ends_with("/base.js") {
        return None;
    }
    Some(parsed.into())
}

static SESSION_CACHE: OnceLock<tokio::sync::Mutex<Option<WebRemixSession>>> = OnceLock::new();
static SESSION_FETCH_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

async fn lookup_fresh_session(
    cache: &tokio::sync::Mutex<Option<WebRemixSession>>,
    sapisid_hash: &str,
) -> Option<WebRemixSession> {
    let guard = cache.lock().await;
    guard
        .as_ref()
        .filter(|sess| {
            sess.sapisid_hash == sapisid_hash
                && sess.fetched_at.elapsed() < BOOTSTRAP_TTL
                && sess.base_js_path.is_file()
        })
        .cloned()
}

pub(crate) async fn get_web_remix_session(
    http: &reqwest::Client,
    cookie: &str,
    sapisid: &str,
    video_id: &str,
    cancel: &AtomicBool,
) -> Option<WebRemixSession> {
    if cancel.load(Ordering::Relaxed) || !crate::models::is_video_id(video_id) {
        return None;
    }
    let sapisid_hash = hash_short(sapisid);
    let cache = SESSION_CACHE.get_or_init(|| tokio::sync::Mutex::new(None));
    if let Some(sess) = lookup_fresh_session(cache, &sapisid_hash).await {
        return Some(sess);
    }

    // Single-flight guard prevents concurrent track loads/preloads from downloading
    // `music.youtube.com` HTML + 2.7 MB `base.js` simultaneously.
    let fetch_lock = SESSION_FETCH_LOCK.get_or_init(|| tokio::sync::Mutex::new(()));
    let _fetch_guard = race_with_cancel(fetch_lock.lock(), cancel).await?;

    // Re-check cache in case the previous holder just populated it.
    if let Some(sess) = lookup_fresh_session(cache, &sapisid_hash).await {
        return Some(sess);
    }

    let fresh = fetch_web_remix_session(http, cookie, &sapisid_hash, video_id, cancel).await?;
    let mut guard = cache.lock().await;
    *guard = Some(fresh.clone());
    Some(fresh)
}

pub async fn invalidate_web_remix_session() {
    if let Some(cache) = SESSION_CACHE.get() {
        *cache.lock().await = None;
    }
}

async fn fetch_web_remix_session(
    http: &reqwest::Client,
    cookie: &str,
    sapisid_hash: &str,
    video_id: &str,
    cancel: &AtomicBool,
) -> Option<WebRemixSession> {
    let watch_url = format!("https://music.youtube.com/watch?v={video_id}");
    let (html, mut js_path) = match fetch_music_html(http, &watch_url, cookie, cancel).await {
        Some(h) => {
            if let Some(path) = extract_js_url(&h) {
                (h, Some(path))
            } else {
                let home = fetch_music_html(http, MUSIC_HOME_URL, cookie, cancel).await?;
                let path = extract_js_url(&home);
                (home, path)
            }
        }
        None => {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let home = fetch_music_html(http, MUSIC_HOME_URL, cookie, cancel).await?;
            let path = extract_js_url(&home);
            (home, path)
        }
    };

    let logged_in = extract_json_bool(&html, "LOGGED_IN").unwrap_or(false);
    if !logged_in {
        log::debug!("music.youtube.com session is not logged in; skipping WEB_REMIX_HQ bootstrap");
        return None;
    }

    let visitor_data = extract_json_str(&html, "VISITOR_DATA");
    let client_version =
        extract_json_str(&html, "INNERTUBE_CLIENT_VERSION").unwrap_or_else(|| DEFAULT_CLIENT_VERSION.to_string());
    let session_index =
        extract_json_str(&html, "SESSION_INDEX").unwrap_or_else(|| "0".to_string());
    let delegated_session_id = extract_json_str(&html, "DELEGATED_SESSION_ID");

    let js_path = match js_path.take() {
        Some(p) => p,
        None => {
            // Fallback: fetch watch page explicitly if home HTML omitted jsUrl.
            let watch_html = fetch_music_html(http, &watch_url, cookie, cancel).await?;
            extract_js_url(&watch_html)?
        }
    };
    let js_url = resolve_and_validate_base_js_url(&js_path)?;

    let (base_js_path, base_js_sha256, signature_timestamp) =
        ensure_base_js_cached(http, &js_url, cancel).await?;

    Some(WebRemixSession {
        sapisid_hash: sapisid_hash.to_string(),
        logged_in,
        visitor_data,
        client_version,
        session_index,
        delegated_session_id,
        js_url,
        base_js_path,
        base_js_sha256,
        signature_timestamp,
        fetched_at: Instant::now(),
    })
}

async fn read_response_bytes_bounded(
    resp: reqwest::Response,
    max_bytes: usize,
    cancel: &AtomicBool,
) -> Option<Vec<u8>> {
    if resp.content_length().is_some_and(|n| n > max_bytes as u64) {
        return None;
    }
    let init_cap = resp
        .content_length()
        .map(|n| (n as usize).min(max_bytes))
        .unwrap_or(0)
        .min(512 * 1024);
    let mut buf = Vec::with_capacity(init_cap);
    read_response_into_bounded(resp, &mut buf, max_bytes, wait_atomic_cancel(cancel))
        .await
        .ok()
        .map(|()| buf)
}

async fn fetch_music_html(
    http: &reqwest::Client,
    url: &str,
    cookie: &str,
    cancel: &AtomicBool,
) -> Option<String> {
    let mut req = http
        .get(url)
        .timeout(Duration::from_secs(10))
        .header(USER_AGENT, DESKTOP_USER_AGENT)
        .header(ACCEPT_LANGUAGE, "ko-KR,ko;q=0.9,en-US;q=0.8,en;q=0.7");
    if !cookie.is_empty() {
        req = req.header(COOKIE, cookie);
    }
    let resp = race_with_cancel(req.send(), cancel).await?.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let raw = read_response_bytes_bounded(resp, MAX_MUSIC_HTML_BYTES, cancel).await?;
    String::from_utf8(raw).ok()
}

fn extract_json_after_colon<'a>(html: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{key}\"");
    let start = html.find(&needle)?;
    let rest = &html[start + needle.len()..];
    let colon = rest.find(':')?;
    Some(rest[colon + 1..].trim_start())
}

fn extract_json_bool(html: &str, key: &str) -> Option<bool> {
    let after_colon = extract_json_after_colon(html, key)?;
    if after_colon.starts_with("true") {
        Some(true)
    } else if after_colon.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

fn extract_json_str(html: &str, key: &str) -> Option<String> {
    let quoted = extract_json_after_colon(html, key)?.strip_prefix('"')?;
    let end = quoted.find('"')?;
    let val = &quoted[..end];
    (!val.is_empty()).then(|| val.to_string())
}

fn extract_js_url(html: &str) -> Option<String> {
    static RE_JS_URL: OnceLock<Regex> = OnceLock::new();
    let re = RE_JS_URL.get_or_init(|| {
        Regex::new(r#"(?:"jsUrl"\s*:\s*"([^"]+/base\.js)"|src="(/s/player/[^"]+/base\.js)")"#)
            .unwrap()
    });
    re.captures(html)
        .and_then(|c| c.get(1).or_else(|| c.get(2)))
        .map(|m| m.as_str().replace("\\/", "/"))
}

fn extract_signature_timestamp(base_js: &str) -> Option<u64> {
    const NEEDLE: &str = "signatureTimestamp";
    for (idx, _) in base_js.match_indices(NEEDLE) {
        let rest = base_js[idx + NEEDLE.len()..].trim_start();
        let Some(after_colon) = rest.strip_prefix(':') else {
            continue;
        };
        let digits = after_colon.trim_start();
        let len = digits.bytes().take_while(|b| b.is_ascii_digit()).count();
        if len > 0 {
            if let Ok(val) = digits[..len].parse::<u64>() {
                return Some(val);
            }
        }
    }
    None
}

fn base_js_cache_dir() -> Option<PathBuf> {
    let dir = app_local_data_dir()?.join("cache");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

fn write_file_atomic_create_new(dir: &Path, target: &Path, key: &str, data: &[u8]) -> bool {
    let mut nonce = [0u8; 8];
    rand::thread_rng().fill_bytes(&mut nonce);
    let tmp_path = dir.join(format!(
        "melodesk-basejs-{key}-{}-{}.tmp",
        std::process::id(),
        hex::encode(nonce)
    ));
    let written = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(data)?;
        file.flush()?;
        Ok(())
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
        return false;
    }
    if std::fs::rename(&tmp_path, target).is_ok() {
        return true;
    }
    // On Windows, `rename` fails if destination already exists; replace stale entry cleanly.
    let _ = std::fs::remove_file(target);
    let renamed = std::fs::rename(&tmp_path, target).is_ok();
    if !renamed {
        let _ = std::fs::remove_file(&tmp_path);
    }
    renamed && target.is_file()
}

async fn ensure_base_js_cached(
    http: &reqwest::Client,
    js_url: &str,
    cancel: &AtomicBool,
) -> Option<(PathBuf, [u8; 32], Option<u64>)> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let key = hash_short(js_url);
    let cache_dir = base_js_cache_dir()?;
    let cache_path = cache_dir.join(format!("melodesk-basejs-{key}.js"));

    // Read cached 2.7 MB base.js on a blocking thread so async Tokio workers stay responsive.
    let read_path = cache_path.clone();
    if let Ok(Some((sha256, sts_opt))) = tokio::task::spawn_blocking(move || {
        let meta = std::fs::metadata(&read_path).ok()?;
        if meta.len() > MAX_BASE_JS_BYTES as u64 {
            return None;
        }
        let raw = std::fs::read(&read_path).ok()?;
        if raw.len() <= 200_000 || raw.len() > MAX_BASE_JS_BYTES {
            return None;
        }
        let existing = std::str::from_utf8(&raw).ok()?;
        if existing.contains("_yt_player") {
            Some((sha256_bytes(&raw), extract_signature_timestamp(existing)))
        } else {
            None
        }
    })
    .await
    {
        return Some((cache_path, sha256, sts_opt));
    }

    let req = http
        .get(js_url)
        .timeout(Duration::from_secs(15))
        .header(USER_AGENT, DESKTOP_USER_AGENT);
    let resp = race_with_cancel(req.send(), cancel).await?.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let raw = read_response_bytes_bounded(resp, MAX_BASE_JS_BYTES, cancel).await?;
    if raw.len() < 100_000 {
        return None;
    }
    let js_str = std::str::from_utf8(&raw).ok()?;
    if !js_str.contains("_yt_player") {
        return None;
    }
    let sha256 = sha256_bytes(&raw);
    let sts = extract_signature_timestamp(js_str);
    let write_path = cache_path.clone();
    let dir_for_write = cache_dir.clone();
    let ok = tokio::task::spawn_blocking(move || {
        write_file_atomic_create_new(&dir_for_write, &write_path, &key, &raw)
    })
    .await
    .unwrap_or(false);
    ok.then_some((cache_path, sha256, sts))
}

/// Locates the insertion offset and constructs our dynamic `__ytm_decipher(url, sp, s)` hook
/// right before the closing of YouTube's `base.js` `_yt_player` IIFE.
fn find_decipher_hook_insertion(base_js: &str) -> Result<(usize, String), String> {
    static RE_DEF: OnceLock<Regex> = OnceLock::new();
    static RE_DEF_RELAXED: OnceLock<Regex> = OnceLock::new();
    static RE_CALLER: OnceLock<Regex> = OnceLock::new();

    let re_def = RE_DEF.get_or_init(|| {
        Regex::new(
            r#"([a-zA-Z0-9_$]+)=function\([a-zA-Z0-9_$]+,[a-zA-Z0-9_$]+="",[a-zA-Z0-9_$]+=""\)\{[a-zA-Z0-9_$]+=new g\.[a-zA-Z0-9_$]+\([a-zA-Z0-9_$]+,!0\);[a-zA-Z0-9_$]+\.set\("alr","yes"\)"#,
        )
        .unwrap()
    });
    let re_def_relaxed = RE_DEF_RELAXED.get_or_init(|| {
        Regex::new(
            r#"([a-zA-Z0-9_$]+)=function\([^)]{1,40}\)\{[^}]{0,60}new g\.[a-zA-Z0-9_$]+\([^,]+,!0\);[a-zA-Z0-9_$]+\.set\("alr","yes"\)"#,
        )
        .unwrap()
    });
    let re_caller = RE_CALLER.get_or_init(|| {
        Regex::new(
            r#"([a-zA-Z0-9_$]+)\([a-zA-Z0-9_$]+\|\|[a-zA-Z0-9_$]+\.url\|\|"",[a-zA-Z0-9_$]+,[a-zA-Z0-9_$]+\)"#,
        )
        .unwrap()
    });

    // Fast path: anchor on the rare literal `.set("alr","yes")` via SIMD substring search
    // before running regexes over a tiny local window (~256B instead of scanning ~2.5MB base.js).
    const ALR_MARKER: &str = r#".set("alr","yes")"#;
    let mut fn_name: Option<&str> = None;
    for (idx, _) in base_js.match_indices(ALR_MARKER) {
        let mut win_start = idx.saturating_sub(256);
        while win_start > 0 && !base_js.is_char_boundary(win_start) {
            win_start -= 1;
        }
        let window = &base_js[win_start..idx + ALR_MARKER.len()];
        if let Some(m) = re_def
            .captures(window)
            .or_else(|| re_def_relaxed.captures(window))
            .and_then(|c| c.get(1))
        {
            fn_name = Some(m.as_str());
            break;
        }
    }

    let fn_name = fn_name
        .or_else(|| {
            re_def
                .captures(base_js)
                .or_else(|| re_def_relaxed.captures(base_js))
                .or_else(|| re_caller.captures(base_js))
                .and_then(|c| c.get(1))
                .map(|m| m.as_str())
        })
        .ok_or_else(|| "could not locate base.js URL decipher function".to_string())?;

    let iife_end = base_js
        .rfind("})(_yt_player);")
        .or_else(|| base_js.rfind("})(_yt_player)"))
        .ok_or_else(|| "could not locate _yt_player IIFE closing marker".to_string())?;

    let hook = format!(
        r#";(function(){{var __ser=null;globalThis.__ytm_decipher=function(u,sp,s){{var r={fn_name}(u,sp||"",s||"");if(typeof r==="string")return r;if(__ser&&typeof r[__ser]==="function"){{try{{var cv=r[__ser]();if(typeof cv==="string"&&(cv.indexOf("https://")===0||cv.indexOf("http://")===0))return cv;}}catch(_){{__ser=null;}}}}var proto=Object.getPrototypeOf(r);if(proto){{var ks=Object.getOwnPropertyNames(proto);for(var i=0;i<ks.length;i++){{var k=ks[i];if(k==="constructor"||k==="clone"||k==="get"||k==="set")continue;var fn=r[k];if(typeof fn==="function"&&fn.length===0){{try{{var v=fn.call(r);if(typeof v==="string"&&(v.indexOf("https://")===0||v.indexOf("http://")===0)){{__ser=k;return v;}}}}catch(_){{}}}}}}}}return String(r);}};}})();"#
    );

    Ok((iife_end, hook))
}

/// Inserts our decipher hook in-place right before the `_yt_player` IIFE tail (~15 bytes from EOF),
/// avoiding a second ~2.7 MB allocation and full-buffer copy on every cold QuickJS VM load.
fn inject_decipher_hook_in_place(mut base_js: String) -> Result<String, String> {
    let (iife_end, hook) = find_decipher_hook_insertion(&base_js)?;
    base_js.reserve(hook.len());
    base_js.insert_str(iife_end, &hook);
    Ok(base_js)
}

#[cfg(test)]
fn inject_decipher_hook(base_js: &str) -> Result<String, String> {
    inject_decipher_hook_in_place(base_js.to_string())
}

/// Minimal browser/DOM global shim for executing YouTube's `base.js` cleanly inside QuickJS.
const QUICKJS_BROWSER_SHIM: &str = r#"
(function(g) {
  function noop() {}
  function makeEl() {
    return {
      style: {},
      setAttribute: noop,
      getAttribute: function() { return null; },
      removeAttribute: noop,
      appendChild: function(c) { return c; },
      removeChild: noop,
      insertBefore: function(c) { return c; },
      addEventListener: noop,
      removeEventListener: noop,
      dispatchEvent: function() { return true; },
      getElementsByTagName: function() { return []; },
      getElementsByClassName: function() { return []; },
      querySelector: function() { return null; },
      querySelectorAll: function() { return []; },
      getContext: function() { return null; },
      canPlayType: function() { return ""; },
      cloneNode: function() { return makeEl(); },
      childNodes: [],
      children: [],
      classList: { add: noop, remove: noop, contains: function() { return false; }, toggle: noop }
    };
  }

  var B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  g.btoa = function(input) {
    var str = String(input);
    var out = "";
    for (var i = 0; i < str.length; i += 3) {
      var a = str.charCodeAt(i) & 255;
      var hasB = i + 1 < str.length;
      var hasC = i + 2 < str.length;
      var b = hasB ? (str.charCodeAt(i + 1) & 255) : 0;
      var c = hasC ? (str.charCodeAt(i + 2) & 255) : 0;
      var triple = (a << 16) | (b << 8) | c;
      out += B64[(triple >> 18) & 63];
      out += B64[(triple >> 12) & 63];
      out += hasB ? B64[(triple >> 6) & 63] : "=";
      out += hasC ? B64[triple & 63] : "=";
    }
    return out;
  };
  g.atob = function(input) {
    var str = String(input).replace(/[\t\n\f\r ]+/g, "").replace(/=+$/, "");
    var out = "";
    var bc = 0, bs = 0;
    for (var i = 0; i < str.length; i++) {
      var idx = B64.indexOf(str[i]);
      if (idx < 0) continue;
      bs = (bc % 4) ? (bs * 64 + idx) : idx;
      if (bc++ % 4) out += String.fromCharCode(255 & (bs >> ((-2 * bc) & 6)));
    }
    return out;
  };

  function URLSearchParamsShim(init) {
    this._pairs = [];
    if (typeof init === "string") {
      var s = init.charAt(0) === "?" ? init.slice(1) : init;
      if (s) {
        var parts = s.split("&");
        for (var i = 0; i < parts.length; i++) {
          if (!parts[i]) continue;
          var eq = parts[i].indexOf("=");
          var k = eq >= 0 ? parts[i].slice(0, eq) : parts[i];
          var v = eq >= 0 ? parts[i].slice(eq + 1) : "";
          try { k = decodeURIComponent(k.replace(/\+/g, " ")); } catch (_) {}
          try { v = decodeURIComponent(v.replace(/\+/g, " ")); } catch (_) {}
          this._pairs.push([k, v]);
        }
      }
    }
  }
  URLSearchParamsShim.prototype.get = function(k) {
    for (var i = 0; i < this._pairs.length; i++) if (this._pairs[i][0] === k) return this._pairs[i][1];
    return null;
  };
  URLSearchParamsShim.prototype.has = function(k) { return this.get(k) !== null; };
  URLSearchParamsShim.prototype.set = function(k, v) {
    var found = false;
    var next = [];
    for (var i = 0; i < this._pairs.length; i++) {
      if (this._pairs[i][0] === k) {
        if (!found) { next.push([k, String(v)]); found = true; }
      } else {
        next.push(this._pairs[i]);
      }
    }
    if (!found) next.push([k, String(v)]);
    this._pairs = next;
  };
  URLSearchParamsShim.prototype.append = function(k, v) { this._pairs.push([k, String(v)]); };
  URLSearchParamsShim.prototype.delete = function(k) {
    this._pairs = this._pairs.filter(function(p) { return p[0] !== k; });
  };
  URLSearchParamsShim.prototype.toString = function() {
    return this._pairs.map(function(p) { return encodeURIComponent(p[0]) + "=" + encodeURIComponent(p[1]); }).join("&");
  };
  g.URLSearchParams = URLSearchParamsShim;

  function URLShim(url, base) {
    var full = String(url);
    if (base && !/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(full)) {
      full = String(base).replace(/\/[^\/]*$/, "/") + full.replace(/^\//, "");
    }
    var m = full.match(/^([a-zA-Z][a-zA-Z0-9+.-]*:)\/\/([^\/?#]*)([^?#]*)(\?[^#]*)?(#.*)?$/);
    this.href = full;
    this.protocol = m ? m[1] : "https:";
    this.host = m ? m[2] : "music.youtube.com";
    this.hostname = this.host.split(":")[0];
    this.port = this.host.indexOf(":") >= 0 ? this.host.split(":")[1] : "";
    this.pathname = (m && m[3]) ? m[3] : "/";
    this.search = (m && m[4]) ? m[4] : "";
    this.hash = (m && m[5]) ? m[5] : "";
    this.origin = this.protocol + "//" + this.host;
    this.searchParams = new URLSearchParamsShim(this.search);
  }
  URLShim.prototype.toString = function() {
    var q = this.searchParams.toString();
    return this.origin + this.pathname + (q ? "?" + q : "") + this.hash;
  };
  g.URL = URLShim;

  g.TextEncoder = function() {};
  g.TextEncoder.prototype.encode = function(str) {
    var s = unescape(encodeURIComponent(String(str)));
    var out = new Uint8Array(s.length);
    for (var i = 0; i < s.length; i++) out[i] = s.charCodeAt(i);
    return out;
  };
  g.TextDecoder = function() {};
  g.TextDecoder.prototype.decode = function(buf) {
    var arr = buf instanceof Uint8Array ? buf : new Uint8Array(buf || 0);
    var s = "";
    for (var i = 0; i < arr.length; i++) s += String.fromCharCode(arr[i]);
    try { return decodeURIComponent(escape(s)); } catch (_) { return s; }
  };

  g.console = { log: noop, warn: noop, error: noop, info: noop, debug: noop, trace: noop };
  g.setTimeout = function() { return 0; };
  g.clearTimeout = noop;
  g.setInterval = function() { return 0; };
  g.clearInterval = noop;
  g.queueMicrotask = noop;
  g.requestAnimationFrame = function() { return 0; };
  g.cancelAnimationFrame = noop;
  g.performance = { now: function() { return Date.now(); }, timing: { navigationStart: Date.now() }, mark: noop, measure: noop };
  g.navigator = {
    userAgent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36",
    appName: "Netscape",
    appVersion: "5.0 (Windows)",
    platform: "Win32",
    language: "ko-KR",
    languages: ["ko-KR", "ko", "en-US"],
    cookieEnabled: true,
    plugins: [],
    mimeTypes: [],
    mediaCapabilities: {}
  };
  g.location = {
    href: "https://music.youtube.com/watch",
    protocol: "https:",
    host: "music.youtube.com",
    hostname: "music.youtube.com",
    port: "",
    pathname: "/watch",
    search: "",
    hash: "",
    origin: "https://music.youtube.com"
  };
  g.document = {
    cookie: "",
    URL: "https://music.youtube.com/watch",
    referrer: "https://music.youtube.com/",
    domain: "music.youtube.com",
    title: "YouTube Music",
    readyState: "complete",
    visibilityState: "visible",
    hidden: false,
    documentElement: makeEl(),
    head: makeEl(),
    body: makeEl(),
    createElement: makeEl,
    createElementNS: makeEl,
    createTextNode: function() { return {}; },
    getElementById: function() { return null; },
    getElementsByTagName: function() { return []; },
    getElementsByClassName: function() { return []; },
    querySelector: function() { return null; },
    querySelectorAll: function() { return []; },
    addEventListener: noop,
    removeEventListener: noop,
    defaultView: g
  };
  g.screen = { width: 1920, height: 1080, availWidth: 1920, availHeight: 1040, colorDepth: 24, pixelDepth: 24 };
  g.history = { pushState: noop, replaceState: noop };
  g.localStorage = { getItem: function() { return null; }, setItem: noop, removeItem: noop };
  g.sessionStorage = { getItem: function() { return null; }, setItem: noop, removeItem: noop };
  g.matchMedia = function() { return { matches: false, addListener: noop, removeListener: noop, addEventListener: noop, removeEventListener: noop }; };
  g.addEventListener = noop;
  g.removeEventListener = noop;
  g.dispatchEvent = function() { return true; };
  g.XMLHttpRequest = function() { this.open = noop; this.send = noop; this.setRequestHeader = noop; };
  g.Image = function() {};
  g.HTMLElement = function() {};
  g.Element = function() {};
  g.Node = { ELEMENT_NODE: 1 };
  g.Event = function() {};
  g.CustomEvent = function() {};
  g.MediaSource = { isTypeSupported: function() { return true; } };
  g.crypto = {
    getRandomValues: function(arr) {
      for (var i = 0; i < arr.length; i++) arr[i] = (Math.random() * 256) | 0;
      return arr;
    }
  };
  g.ytcfg = { data_: {}, get: function() { return undefined; }, set: noop };
  g.window = g;
  g.self = g;
  g.top = g;
  g.parent = g;
  g.frames = g;
})(globalThis);
"#;

enum CipherMsg {
    Decipher(DecipherJob),
    Evict,
}

struct DecipherJob {
    js_url: String,
    base_js_path: PathBuf,
    base_js_sha256: [u8; 32],
    raw_url: String,
    sp: String,
    sig: String,
    job_cancel: Arc<AtomicBool>,
    reply: tokio::sync::oneshot::Sender<Result<String, String>>,
}

struct LoadedQuickJs {
    js_url: String,
    base_js_sha256: [u8; 32],
    runtime: Runtime,
    context: Context,
}

fn bytecode_cache_path(base_js_path: &Path) -> PathBuf {
    base_js_path.with_extension("qbc")
}

fn bytecode_tag_sha256() -> [u8; 32] {
    sha256_bytes(BYTECODE_VERSION_TAG)
}

fn encode_bytecode_cache(base_js_sha256: &[u8; 32], payload: &[u8]) -> Vec<u8> {
    let tag_hash = bytecode_tag_sha256();
    let payload_hash = sha256_bytes(payload);
    let mut out = Vec::with_capacity(BYTECODE_HEADER_LEN + payload.len());
    out.extend_from_slice(BYTECODE_MAGIC);
    out.extend_from_slice(&tag_hash);
    out.extend_from_slice(base_js_sha256);
    out.extend_from_slice(&payload_hash);
    out.extend_from_slice(payload);
    out
}

fn read_verified_bytecode_cache(path: &Path, expected_base_sha256: &[u8; 32]) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(path).ok()?;
    let max_total = (BYTECODE_HEADER_LEN + MAX_BYTECODE_BYTES) as u64;
    if meta.len() < BYTECODE_HEADER_LEN as u64 || meta.len() > max_total {
        return None;
    }
    let raw = std::fs::read(path).ok()?;
    if raw.len() < BYTECODE_HEADER_LEN || raw.len() > BYTECODE_HEADER_LEN + MAX_BYTECODE_BYTES {
        return None;
    }
    if &raw[..8] != BYTECODE_MAGIC {
        return None;
    }
    let expected_tag = bytecode_tag_sha256();
    if !constant_time_eq(&raw[8..40], &expected_tag)
        || !constant_time_eq(&raw[40..72], expected_base_sha256)
    {
        return None;
    }
    let payload = &raw[BYTECODE_HEADER_LEN..];
    if payload.is_empty() || !constant_time_eq(&raw[72..104], &sha256_bytes(payload)) {
        return None;
    }
    Some(payload.to_vec())
}

/// Adapts hooked `base.js` for ES module compilation by binding `this` of the `_yt_player` IIFE
/// to `globalThis` (since strict-mode modules otherwise pass `this === undefined` to `var window=this`).
fn adapt_hooked_js_for_module(hooked_js: &str) -> Option<String> {
    let trimmed = hooked_js.trim_end();
    let (prefix, suffix) = if let Some(p) = trimmed.strip_suffix("})(_yt_player);") {
        (p, "}).call(globalThis,_yt_player);")
    } else if let Some(p) = trimmed.strip_suffix("})(_yt_player)") {
        (p, "}).call(globalThis,_yt_player)")
    } else {
        return None;
    };
    let mut out = String::with_capacity(prefix.len() + suffix.len());
    out.push_str(prefix);
    out.push_str(suffix);
    Some(out)
}

fn install_interrupt_deadline(
    runtime: &Runtime,
    budget: Duration,
    cancel: Option<Arc<AtomicBool>>,
) -> Arc<AtomicBool> {
    let tripped = Arc::new(AtomicBool::new(false));
    let tripped_cb = Arc::clone(&tripped);
    let deadline = Instant::now() + budget;
    runtime.set_interrupt_handler(Some(Box::new(move || {
        if cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) || Instant::now() >= deadline
        {
            tripped_cb.store(true, Ordering::Release);
            true
        } else {
            false
        }
    })));
    tripped
}

impl LoadedQuickJs {
    fn new_sandboxed_runtime() -> Result<(Runtime, Context), String> {
        let runtime = Runtime::new().map_err(|e| format!("QuickJS runtime init failed: {e}"))?;
        runtime.set_max_stack_size(VM_JS_MAX_STACK_BYTES);
        runtime.set_memory_limit(VM_JS_MEMORY_LIMIT_BYTES);
        let context = Context::full(&runtime)
            .map_err(|e| format!("QuickJS context init failed: {e}"))?;
        Ok((runtime, context))
    }

    fn load(
        js_url: String,
        base_js_path: &Path,
        expected_sha256: [u8; 32],
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<Self, String> {
        // Fast cold-wake path (~35 ms vs ~309 ms): load cryptographically verified precompiled
        // QuickJS bytecode keyed by `base.js` SHA-256 + rquickjs version tag. Fail-safe falls back
        // to source compilation on any mismatch or error.
        let qbc_path = bytecode_cache_path(base_js_path);
        if let Some(bytecode) = read_verified_bytecode_cache(&qbc_path, &expected_sha256) {
            match Self::load_from_bytecode_with_timeout(
                js_url.clone(),
                expected_sha256,
                &bytecode,
                VM_LOAD_TIMEOUT,
                cancel.clone(),
            ) {
                Ok(vm) => return Ok(vm),
                Err(err) => {
                    log::debug!("QuickJS bytecode cache miss/fallback ({err}); recompiling from source");
                    let _ = std::fs::remove_file(&qbc_path);
                }
            }
        }

        let meta = std::fs::metadata(base_js_path)
            .map_err(|e| format!("failed to stat cached base.js: {e}"))?;
        if meta.len() > MAX_BASE_JS_BYTES as u64 {
            return Err("cached base.js exceeds 8 MiB limit".to_string());
        }
        let raw = std::fs::read(base_js_path)
            .map_err(|e| format!("failed to read cached base.js: {e}"))?;
        if raw.len() > MAX_BASE_JS_BYTES {
            return Err("cached base.js exceeds 8 MiB limit".to_string());
        }
        let actual_sha256 = sha256_bytes(&raw);
        if !constant_time_eq(&actual_sha256, &expected_sha256) {
            return Err("cached base.js SHA-256 integrity check failed".to_string());
        }
        let base_js = String::from_utf8(raw)
            .map_err(|e| format!("cached base.js is not valid UTF-8: {e}"))?;
        let hooked = inject_decipher_hook_in_place(base_js)?;

        // Try compiling as a QuickJS Module so we can persist verified bytecode for future cold wakes;
        // if strict-mode module compilation/eval fails on any script quirk, fall back to classic eval.
        if let Some(module_src) = adapt_hooked_js_for_module(&hooked) {
            match Self::compile_and_load_module_with_timeout(
                js_url.clone(),
                expected_sha256,
                &module_src,
                VM_LOAD_TIMEOUT,
                cancel.clone(),
            ) {
                Ok((vm, bytecode)) => {
                    if let Some(dir) = qbc_path.parent() {
                        let encoded = encode_bytecode_cache(&expected_sha256, &bytecode);
                        let key = hash_short(&js_url);
                        let _ = write_file_atomic_create_new(
                            dir,
                            &qbc_path,
                            &format!("{key}-qbc"),
                            &encoded,
                        );
                    }
                    return Ok(vm);
                }
                Err(err) => {
                    log::debug!("QuickJS module bytecode compile fallback: {err}");
                }
            }
        }

        Self::load_from_hooked_js_with_timeout(
            js_url,
            expected_sha256,
            &hooked,
            VM_LOAD_TIMEOUT,
            cancel,
        )
    }

    fn load_from_bytecode_with_timeout(
        js_url: String,
        base_js_sha256: [u8; 32],
        bytecode: &[u8],
        budget: Duration,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<Self, String> {
        let (runtime, context) = Self::new_sandboxed_runtime()?;
        let tripped = install_interrupt_deadline(&runtime, budget, cancel);
        let eval_res = context.with(|ctx| -> Result<(), String> {
            let mut opts = EvalOptions::default();
            opts.strict = false;
            ctx.eval_with_options::<(), _>(QUICKJS_BROWSER_SHIM, opts)
                .catch(&ctx)
                .map_err(|e| format!("QuickJS shim error: {e:?}"))?;

            // SAFETY: `bytecode` was authenticated via `BYTECODE_MAGIC`, `BYTECODE_VERSION_TAG`,
            // `base_js_sha256`, and payload SHA-256 before reaching this call.
            let module = unsafe { Module::load(ctx.clone(), bytecode) }
                .catch(&ctx)
                .map_err(|e| format!("QuickJS bytecode load error: {e:?}"))?;
            let (_, promise) = module
                .eval()
                .catch(&ctx)
                .map_err(|e| format!("QuickJS bytecode eval error: {e:?}"))?;
            promise
                .finish::<()>()
                .catch(&ctx)
                .map_err(|e| format!("QuickJS bytecode module finish error: {e:?}"))?;
            let _: Function = ctx
                .globals()
                .get("__ytm_decipher")
                .catch(&ctx)
                .map_err(|e| format!("QuickJS bytecode missing __ytm_decipher: {e:?}"))?;
            Ok(())
        });
        runtime.set_interrupt_handler(None);
        if tripped.load(Ordering::Acquire) {
            return Err("QuickJS bytecode load interrupted (timeout or cancelled)".to_string());
        }
        eval_res?;
        Ok(Self {
            js_url,
            base_js_sha256,
            runtime,
            context,
        })
    }

    fn compile_and_load_module_with_timeout(
        js_url: String,
        base_js_sha256: [u8; 32],
        module_src: &str,
        budget: Duration,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<(Self, Vec<u8>), String> {
        let (runtime, context) = Self::new_sandboxed_runtime()?;
        let tripped = install_interrupt_deadline(&runtime, budget, cancel);
        let eval_res = context.with(|ctx| -> Result<Vec<u8>, String> {
            let mut opts = EvalOptions::default();
            opts.strict = false;
            ctx.eval_with_options::<(), _>(QUICKJS_BROWSER_SHIM, opts)
                .catch(&ctx)
                .map_err(|e| format!("QuickJS shim error: {e:?}"))?;

            let declared = Module::declare(ctx.clone(), "base.js", module_src)
                .catch(&ctx)
                .map_err(|e| format!("QuickJS module compile error: {e:?}"))?;
            // QuickJS frees a module's bytecode function upon `eval()`, so serialize BEFORE `eval()`.
            let bytecode = declared
                .write(WriteOptions {
                    strip_debug: true,
                    ..Default::default()
                })
                .catch(&ctx)
                .map_err(|e| format!("QuickJS module write error: {e:?}"))?;
            let (_, promise) = declared
                .eval()
                .catch(&ctx)
                .map_err(|e| format!("QuickJS module eval error: {e:?}"))?;
            promise
                .finish::<()>()
                .catch(&ctx)
                .map_err(|e| format!("QuickJS module finish error: {e:?}"))?;
            let _: Function = ctx
                .globals()
                .get("__ytm_decipher")
                .catch(&ctx)
                .map_err(|e| format!("QuickJS module missing __ytm_decipher: {e:?}"))?;
            Ok(bytecode)
        });
        runtime.set_interrupt_handler(None);
        if tripped.load(Ordering::Acquire) {
            return Err("QuickJS module load interrupted (timeout or cancelled)".to_string());
        }
        let bytecode = eval_res?;
        Ok((
            Self {
                js_url,
                base_js_sha256,
                runtime,
                context,
            },
            bytecode,
        ))
    }

    #[cfg(test)]
    fn load_from_hooked_js(js_url: String, hooked_js: &str) -> Result<Self, String> {
        Self::load_from_hooked_js_with_timeout(
            js_url,
            sha256_bytes(hooked_js.as_bytes()),
            hooked_js,
            VM_LOAD_TIMEOUT,
            None,
        )
    }

    fn load_from_hooked_js_with_timeout(
        js_url: String,
        base_js_sha256: [u8; 32],
        hooked_js: &str,
        budget: Duration,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<Self, String> {
        let (runtime, context) = Self::new_sandboxed_runtime()?;

        let tripped = install_interrupt_deadline(&runtime, budget, cancel);
        let eval_res = context.with(|ctx| -> Result<(), String> {
            let mut opts = EvalOptions::default();
            opts.strict = false;
            ctx.eval_with_options::<(), _>(QUICKJS_BROWSER_SHIM, opts)
                .catch(&ctx)
                .map_err(|e| format!("QuickJS shim error: {e:?}"))?;

            let mut opts2 = EvalOptions::default();
            opts2.strict = false;
            ctx.eval_with_options::<(), _>(hooked_js, opts2)
                .catch(&ctx)
                .map_err(|e| format!("QuickJS base.js eval error: {e:?}"))?;
            Ok(())
        });
        runtime.set_interrupt_handler(None);

        if tripped.load(Ordering::Acquire) {
            return Err("QuickJS base.js load interrupted (timeout or cancelled)".to_string());
        }
        eval_res?;

        Ok(Self {
            js_url,
            base_js_sha256,
            runtime,
            context,
        })
    }

    fn decipher_with_timeout(
        &self,
        raw_url: &str,
        sp: &str,
        sig: &str,
        budget: Duration,
        cancel: Option<Arc<AtomicBool>>,
    ) -> (Result<String, String>, bool) {
        let tripped = install_interrupt_deadline(&self.runtime, budget, cancel);
        let res = self.context.with(|ctx| {
            let func: Function = ctx
                .globals()
                .get("__ytm_decipher")
                .catch(&ctx)
                .map_err(|e| format!("missing __ytm_decipher in QuickJS: {e:?}"))?;
            let out: String = func
                .call((raw_url, sp, sig))
                .catch(&ctx)
                .map_err(|e| format!("__ytm_decipher call failed: {e:?}"))?;
            Ok(out)
        });
        self.runtime.set_interrupt_handler(None);
        let was_interrupted = tripped.load(Ordering::Acquire);
        if was_interrupted {
            (
                Err("QuickJS decipher interrupted (timeout or cancelled)".to_string()),
                true,
            )
        } else {
            (res, false)
        }
    }

    #[cfg(test)]
    fn decipher(&self, raw_url: &str, sp: &str, sig: &str) -> Result<String, String> {
        self.decipher_with_timeout(raw_url, sp, sig, VM_DECIPHER_TIMEOUT, None)
            .0
    }
}

static CIPHER_SENDER: OnceLock<Result<SyncSender<CipherMsg>, String>> = OnceLock::new();

fn cipher_worker_sender() -> Result<&'static SyncSender<CipherMsg>, String> {
    let res = CIPHER_SENDER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<CipherMsg>(16);
        std::thread::Builder::new()
            .name("ytm-cipher-js".to_string())
            .stack_size(VM_THREAD_STACK_BYTES)
            .spawn(move || {
                let mut loaded: Option<LoadedQuickJs> = None;
                loop {
                    let msg = if loaded.is_some() {
                        match rx.recv_timeout(VM_IDLE_EVICT) {
                            Ok(m) => m,
                            Err(RecvTimeoutError::Timeout) => {
                                // Free QuickJS VM after extended inactivity so idle RAM stays minimal.
                                loaded = None;
                                continue;
                            }
                            Err(RecvTimeoutError::Disconnected) => break,
                        }
                    } else {
                        match rx.recv() {
                            Ok(m) => m,
                            Err(_) => break,
                        }
                    };

                    let job = match msg {
                        CipherMsg::Evict => {
                            loaded = None;
                            continue;
                        }
                        CipherMsg::Decipher(j) => j,
                    };

                    if job.reply.is_closed() || job.job_cancel.load(Ordering::Relaxed) {
                        continue;
                    }

                    let needs_load = loaded.as_ref().is_none_or(|vm| {
                        vm.js_url != job.js_url
                            || !constant_time_eq(&vm.base_js_sha256, &job.base_js_sha256)
                    });
                    if needs_load {
                        loaded = None;
                        match LoadedQuickJs::load(
                            job.js_url.clone(),
                            &job.base_js_path,
                            job.base_js_sha256,
                            Some(Arc::clone(&job.job_cancel)),
                        ) {
                            Ok(vm) => loaded = Some(vm),
                            Err(err) => {
                                let _ = job.reply.send(Err(err));
                                continue;
                            }
                        }
                    }

                    if job.reply.is_closed() || job.job_cancel.load(Ordering::Relaxed) {
                        continue;
                    }

                    let (res, interrupted) = match loaded.as_ref() {
                        Some(vm) => vm.decipher_with_timeout(
                            &job.raw_url,
                            &job.sp,
                            &job.sig,
                            VM_DECIPHER_TIMEOUT,
                            Some(Arc::clone(&job.job_cancel)),
                        ),
                        None => (Err("QuickJS VM unavailable".to_string()), false),
                    };
                    if interrupted {
                        loaded = None;
                    }
                    let _ = job.reply.send(res.map(|url| strip_alr_param(&url)));
                }
            })
            .map_err(|e| format!("failed to spawn ytm-cipher-js thread: {e}"))?;
        Ok(tx)
    });
    res.as_ref().map_err(Clone::clone)
}

/// Requests immediate eviction of the warm QuickJS VM when playback pauses into long idle or
/// disposes (non-blocking; no-op if the worker thread was never spawned).
pub(crate) fn evict_idle_vm() {
    if let Some(Ok(sender)) = CIPHER_SENDER.get() {
        let _ = sender.try_send(CipherMsg::Evict);
    }
}

struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Deciphers a `WEB_REMIX` stream URL (both `s` signatureCipher and `n` throttle challenge)
/// using the cached `base.js` in our warm / bytecode-cached embedded QuickJS VM.
pub(crate) async fn decipher_stream_url(
    session: &WebRemixSession,
    raw_url: &str,
    sp: &str,
    sig: &str,
    cancel: &AtomicBool,
) -> Result<String, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("cancelled".to_string());
    }
    let sender = cipher_worker_sender()?;
    let job_cancel = Arc::new(AtomicBool::new(false));
    let _cancel_guard = CancelOnDrop(Arc::clone(&job_cancel));
    let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
    let msg = CipherMsg::Decipher(DecipherJob {
        js_url: session.js_url.clone(),
        base_js_path: session.base_js_path.clone(),
        base_js_sha256: session.base_js_sha256,
        raw_url: raw_url.to_string(),
        sp: sp.to_string(),
        sig: sig.to_string(),
        job_cancel,
        reply: reply_tx,
    });

    match sender.try_send(msg) {
        Ok(()) => {}
        Err(mpsc::TrySendError::Full(msg)) => {
            tokio::task::spawn_blocking(move || sender.send(msg).map_err(|_| ()))
                .await
                .map_err(|e| format!("cipher task join error: {e}"))?
                .map_err(|()| "cipher worker channel closed".to_string())?;
        }
        Err(mpsc::TrySendError::Disconnected(_)) => {
            return Err("cipher worker channel closed".to_string());
        }
    }

    let waited = race_with_cancel(tokio::time::timeout(Duration::from_secs(15), reply_rx), cancel)
        .await
        .ok_or_else(|| "cancelled".to_string())?;
    waited
        .map_err(|_| "cipher decipher timed out".to_string())?
        .map_err(|_| "cipher worker channel closed".to_string())?
}

#[cfg(test)]
pub(crate) mod prop_bridge {
    use super::*;

    pub(crate) fn strip_alr_param(raw_url: &str) -> String {
        super::strip_alr_param(raw_url)
    }

    pub(crate) fn encode_bytecode_cache(base_js_sha256: &[u8; 32], payload: &[u8]) -> Vec<u8> {
        super::encode_bytecode_cache(base_js_sha256, payload)
    }

    pub(crate) fn read_verified_bytecode_cache(
        path: &Path,
        expected_base_sha256: &[u8; 32],
    ) -> Option<Vec<u8>> {
        super::read_verified_bytecode_cache(path, expected_base_sha256)
    }

    pub(crate) fn find_decipher_hook_insertion(base_js: &str) -> Result<(usize, String), String> {
        super::find_decipher_hook_insertion(base_js)
    }

    pub(crate) fn run_quickjs_eval_with_timeout(
        js: &str,
        budget: Duration,
    ) -> Result<(), String> {
        LoadedQuickJs::load_from_hooked_js_with_timeout(
            "https://music.youtube.com/s/player/prop/base.js".to_string(),
            sha256_bytes(js.as_bytes()),
            js,
            budget,
            None,
        )
        .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_alr_param_removes_alr_only() {
        let raw = "https://rr1.googlevideo.com/videoplayback?itag=774&alr=yes&n=abc123&sig=xyz";
        let clean = strip_alr_param(raw);
        assert!(!clean.contains("alr=yes"));
        assert!(clean.contains("itag=774"));
        assert!(clean.contains("sig=xyz"));
        invalidate_session_po_token();
    }

    #[test]
    fn bytecode_cache_roundtrip_and_tamper_fallback() {
        let synthetic_base_js = r#"var _yt_player={};(function(g){
          var window=this;
          g.LF=class{
            constructor(u){this.u=u;this.p={};}
            set(k,v){this.p[k]=v;}
            lf(){
              var out=this.u;
              for(var k in this.p){out+=(out.indexOf("?")>=0?"&":"?")+k+"="+this.p[k];}
              return out.replace("n=orig_n","n=solved_n");
            }
          };
          var ZH=function(a,b="",c=""){a=new g.LF(a,!0);a.set("alr","yes");c&&a.set(b,c.split("").reverse().join(""));return a};
          var signatureTimestamp=20779;
        })(_yt_player);"#;

        let base_path = std::env::temp_dir().join(format!(
            "melodesk-test-qbc-{}.js",
            std::process::id()
        ));
        let qbc_path = bytecode_cache_path(&base_path);
        let _ = std::fs::remove_file(&qbc_path);
        std::fs::write(&base_path, synthetic_base_js.as_bytes()).unwrap();
        let sha = sha256_bytes(synthetic_base_js.as_bytes());

        // 1. Cold load compiles module & writes verified .qbc cache file.
        let vm1 = LoadedQuickJs::load("https://music.youtube.com/s/player/test/base.js".to_string(), &base_path, sha, None)
            .expect("first load must compile and cache bytecode");
        assert!(qbc_path.is_file(), ".qbc bytecode cache must be written");
        let out1 = vm1
            .decipher("https://rr1.googlevideo.com/videoplayback?itag=774&n=orig_n", "sig", "dcba")
            .unwrap();
        drop(vm1);

        // 2. Second cold load hits the verified .qbc bytecode cache and produces identical output.
        let vm2 = LoadedQuickJs::load("https://music.youtube.com/s/player/test/base.js".to_string(), &base_path, sha, None)
            .expect("second load must succeed from .qbc cache");
        let out2 = vm2
            .decipher("https://rr1.googlevideo.com/videoplayback?itag=774&n=orig_n", "sig", "dcba")
            .unwrap();
        assert_eq!(out1, out2);
        drop(vm2);

        // 3. Corrupted .qbc file fails verification and cleanly falls back to source compilation.
        let mut corrupt = std::fs::read(&qbc_path).unwrap();
        let last = corrupt.len() - 1;
        corrupt[last] ^= 0xFF;
        std::fs::write(&qbc_path, &corrupt).unwrap();
        assert!(read_verified_bytecode_cache(&qbc_path, &sha).is_none());
        let vm3 = LoadedQuickJs::load("https://music.youtube.com/s/player/test/base.js".to_string(), &base_path, sha, None)
            .expect("corrupt .qbc must fall back to source cleanly");
        assert_eq!(
            vm3.decipher("https://rr1.googlevideo.com/videoplayback?itag=774&n=orig_n", "sig", "dcba").unwrap(),
            out1
        );

        let _ = std::fs::remove_file(&base_path);
        let _ = std::fs::remove_file(&qbc_path);
    }

    #[test]
    fn inject_decipher_hook_and_quickjs_execute_synthetic_base_js() {
        let synthetic_base_js = r#"var _yt_player={};(function(g){
          g.LF=class{
            constructor(u){this.u=u;this.p={};}
            set(k,v){this.p[k]=v;}
            lf(){
              var out=this.u;
              for(var k in this.p){out+=(out.indexOf("?")>=0?"&":"?")+k+"="+this.p[k];}
              return out.replace("n=orig_n","n=solved_n");
            }
          };
          var ZH=function(a,b="",c=""){a=new g.LF(a,!0);a.set("alr","yes");c&&a.set(b,c.split("").reverse().join(""));return a};
          var signatureTimestamp=20779;
        })(_yt_player);"#;

        assert_eq!(extract_signature_timestamp("signatureTimestamp:20779"), Some(20779));
        let hooked = inject_decipher_hook(synthetic_base_js).expect("hook injection must succeed");
        let vm = LoadedQuickJs::load_from_hooked_js("synthetic".to_string(), &hooked)
            .expect("QuickJS must load synthetic base.js");
        let deciphered = vm
            .decipher("https://rr1.googlevideo.com/videoplayback?itag=774&n=orig_n", "sig", "dcba")
            .expect("decipher must succeed");
        let cleaned = strip_alr_param(&deciphered);
        assert!(cleaned.contains("sig=abcd"), "got {cleaned}");
        assert!(cleaned.contains("n=solved_n"), "got {cleaned}");
        assert!(!cleaned.contains("alr=yes"), "got {cleaned}");
    }

    #[test]
    fn base_js_url_allowlist_blocks_userinfo_protocol_relative_and_untrusted_hosts() {
        assert_eq!(
            resolve_and_validate_base_js_url("/s/player/1234abcd/player_ias.vflset/ko_KR/base.js")
                .as_deref(),
            Some("https://music.youtube.com/s/player/1234abcd/player_ias.vflset/ko_KR/base.js")
        );
        assert_eq!(
            resolve_and_validate_base_js_url("https://s.ytimg.com/s/player/abcd/base.js").as_deref(),
            Some("https://s.ytimg.com/s/player/abcd/base.js")
        );
        assert_eq!(
            resolve_and_validate_base_js_url("https://www.youtube.com/s/player/abcd/base.js")
                .as_deref(),
            Some("https://www.youtube.com/s/player/abcd/base.js")
        );

        for bad in [
            "@evil.com/s/player/abcd/base.js",
            "//evil.com/s/player/abcd/base.js",
            "https://music.youtube.com@evil.com/s/player/abcd/base.js",
            "http://music.youtube.com/s/player/abcd/base.js",
            "https://evil.com/s/player/abcd/base.js",
            "https://music.youtube.com/other/base.js",
            "/s/player/../../evil/base.js",
            "https://127.0.0.1/s/player/abcd/base.js",
            "",
        ] {
            assert!(
                resolve_and_validate_base_js_url(bad).is_none(),
                "must reject base.js path/url: {bad}"
            );
        }
    }

    #[test]
    fn quickjs_interrupt_handler_terminates_infinite_loop_and_load_verifies_sha256() {
        let start = Instant::now();
        let err = LoadedQuickJs::load_from_hooked_js_with_timeout(
            "loop-test".to_string(),
            [0u8; 32],
            "while (true) {}",
            Duration::from_millis(120),
            None,
        )
        .err()
        .expect("infinite loop must be interrupted");
        assert!(err.contains("interrupted"), "unexpected err: {err}");
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "interrupt handler must abort promptly"
        );

        // Decipher-time infinite loop must also interrupt cleanly.
        let vm = LoadedQuickJs::load_from_hooked_js(
            "decipher-loop".to_string(),
            "globalThis.__ytm_decipher = function() { while (true) {} };",
        )
        .expect("load loop function");
        let (res, was_interrupted) =
            vm.decipher_with_timeout("u", "sig", "s", Duration::from_millis(120), None);
        assert!(res.is_err());
        assert!(was_interrupted);

        // Tampered base.js on disk fails SHA-256 verification before eval.
        let temp_file = std::env::temp_dir().join(format!(
            "melodesk-test-sha256-{}.js",
            std::process::id()
        ));
        std::fs::write(&temp_file, b"while (true) {}").unwrap();
        let bad_hash = [0xAAu8; 32];
        let load_err = LoadedQuickJs::load(
            "tampered".to_string(),
            &temp_file,
            bad_hash,
            None,
        )
        .err()
        .expect("tampered hash must fail closed before eval");
        let _ = std::fs::remove_file(&temp_file);
        assert!(load_err.contains("SHA-256"), "unexpected err: {load_err}");
    }
}
