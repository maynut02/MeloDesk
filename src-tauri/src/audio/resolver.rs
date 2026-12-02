use crate::account::extract_sapisid;
use crate::audio::cipher;
use crate::audio::http_source::{format_range_header, parse_content_range, CHUNK_SIZE};
use crate::audio::tracking::{write_sapisidhash_scheme, PlaybackTracking};
use crate::audio::{app_local_data_dir, is_allowed_stream_url, lock_unpoison, zeroize_bytes};
use crate::models::{is_video_id, AudioQuality};
use rand::RngCore;
use regex::Regex;
use reqwest::header::{
    HeaderName, HeaderValue, AUTHORIZATION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, COOKIE,
    ORIGIN, RANGE, REFERER, USER_AGENT,
};
use reqwest::StatusCode;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use url::form_urlencoded;

pub const ERR_NEED_ACCOUNT: &str = "YouTube Music 계정을 연결해야 재생할 수 있습니다.";
pub const ERR_UNAVAILABLE: &str =
    "YouTube Music에서 재생할 수 없습니다. 계정 연결과 YouTube Music 이용 가능 여부(Premium)를 확인해 주세요.";
pub const ERR_OFFLINE: &str = "YouTube Music에 연결할 수 없습니다. 인터넷 연결을 확인해 주세요.";

const MUSIC_ORIGIN: &str = "https://music.youtube.com";
const YOUTUBE_ORIGIN: &str = "https://www.youtube.com";
const MUSIC_PLAYER_ENDPOINT: &str =
    "https://music.youtube.com/youtubei/v1/player?prettyPrint=false";
const YOUTUBE_PLAYER_ENDPOINT: &str =
    "https://www.youtube.com/youtubei/v1/player?prettyPrint=false";
const YOUTUBE_VISITOR_ID_ENDPOINT: &str =
    "https://www.youtube.com/youtubei/v1/visitor_id?prettyPrint=false";
const YOUTUBE_SW_JS_DATA_URL: &str = "https://www.youtube.com/sw.js_data";

const DESKTOP_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36";

fn yt_dlp_format_selector(quality: AudioQuality) -> &'static str {
    match quality {
        AudioQuality::High => {
            "774/141/251/140/250/249/139/18/bestaudio[ext=webm]/bestaudio[ext=m4a]/bestaudio/best"
        }
        AudioQuality::Normal => {
            "251/140/250/249/139/774/141/18/bestaudio[abr<=160][ext=webm]/bestaudio[abr<=160][ext=m4a]/bestaudio[abr<=160]/bestaudio/best"
        }
        AudioQuality::Low => {
            "249/139/250/140/251/18/worstaudio[ext=webm]/worstaudio[ext=m4a]/worstaudio/bestaudio/best"
        }
    }
}

const VISITOR_DATA_TTL: Duration = Duration::from_secs(15 * 60);

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static TEMP_COOKIE_COUNTER: AtomicU64 = AtomicU64::new(1);

struct CachedVisitorData {
    value: String,
    fetched_at: Instant,
}

static VISITOR_DATA_CACHE: OnceLock<tokio::sync::Mutex<Option<CachedVisitorData>>> =
    OnceLock::new();

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveSource {
    InnerTube(&'static str),
    YtDlp,
}

#[derive(Debug, Clone)]
pub struct ResolvedAudio {
    pub video_id: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub title: String,
    pub artist: String,
    pub duration_ms: u64,
    pub thumbnail_url: Option<String>,
    pub itag: Option<u32>,
    pub bitrate: u64,
    pub mime_type: Option<String>,
    pub content_length: Option<u64>,
    pub initial_chunk: Option<Arc<Vec<u8>>>,
    pub loudness_db: Option<f32>,
    pub playback_tracking: Option<PlaybackTracking>,
    pub source: ResolveSource,
}

#[inline]
fn starts_with_ascii_ignore_case(haystack: &str, prefix: &str) -> bool {
    let h = haystack.as_bytes();
    let p = prefix.as_bytes();
    h.len() >= p.len() && h[..p.len()].eq_ignore_ascii_case(p)
}

#[inline]
fn contains_ascii_ignore_case(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

#[inline]
fn find_cookie_value<'a>(cookie_header: &'a str, name: &str) -> Option<&'a str> {
    let name_bytes = name.as_bytes();
    for part in cookie_header.split(';') {
        let trimmed = part.trim();
        let bytes = trimmed.as_bytes();
        if bytes.len() > name_bytes.len()
            && &bytes[..name_bytes.len()] == name_bytes
            && bytes[name_bytes.len()] == b'='
        {
            let val = &trimmed[name_bytes.len() + 1..];
            if !val.is_empty() {
                return Some(val);
            }
        }
    }
    None
}

impl ResolvedAudio {
    /// Returns a file extension hint suitable for `symphonia::core::probe::Hint::with_extension`.
    pub fn hint_extension(&self) -> Option<&'static str> {
        if let Some(mime) = self.mime_type.as_deref() {
            if starts_with_ascii_ignore_case(mime, "video/mp4") {
                return Some("mp4");
            }
            if contains_ascii_ignore_case(mime, "mp4")
                || contains_ascii_ignore_case(mime, "m4a")
                || contains_ascii_ignore_case(mime, "mp4a")
            {
                return Some("m4a");
            }
            if contains_ascii_ignore_case(mime, "webm")
                || contains_ascii_ignore_case(mime, "matroska")
            {
                return Some("webm");
            }
            if contains_ascii_ignore_case(mime, "mpeg")
                || contains_ascii_ignore_case(mime, "mp3")
            {
                return Some("mp3");
            }
            if contains_ascii_ignore_case(mime, "ogg")
                || contains_ascii_ignore_case(mime, "vorbis")
            {
                return Some("ogg");
            }
            if contains_ascii_ignore_case(mime, "flac") {
                return Some("flac");
            }
            if contains_ascii_ignore_case(mime, "wav") {
                return Some("wav");
            }
        }
        match self.itag {
            Some(139..=141) => Some("m4a"),
            Some(18 | 22) => Some("mp4"),
            Some(774 | 251 | 250 | 249 | 171) => Some("webm"),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum ResolveError {
    NeedAccount,
    Unavailable(String),
    Offline(String),
    Cancelled,
}

impl ResolveError {
    pub fn user_message(&self) -> String {
        match self {
            Self::NeedAccount => ERR_NEED_ACCOUNT.to_string(),
            Self::Unavailable(msg) => msg.clone(),
            Self::Offline(msg) => msg.clone(),
            Self::Cancelled => String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SignatureCipher {
    raw_url: String,
    sp: String,
    sig: String,
}

#[derive(Debug, Clone)]
struct CandidateFormat {
    itag: Option<u32>,
    url: String,
    signature_cipher: Option<SignatureCipher>,
    mime_type: String,
    audio_codec: Option<String>,
    bitrate: u64,
    content_length: Option<u64>,
    approx_duration_ms: Option<u64>,
}

/// Returns whether a format can be decoded by our Symphonia + native pure-Rust Opus engine
/// (Opus/WebM, AAC/M4A, MP3, Vorbis, FLAC, WAV, PCM, ALAC).
fn is_symphonia_decodable_audio(
    itag: Option<u32>,
    mime_type: &str,
    audio_codec: Option<&str>,
) -> bool {
    // Known YouTube Opus (774/251/250/249), AAC/M4A (141/140/139), Vorbis (171), and muxed MP4-AAC (18/22).
    if matches!(
        itag,
        Some(774 | 141 | 251 | 140 | 250 | 249 | 139 | 171 | 18 | 22)
    ) {
        return true;
    }

    let codec = audio_codec.unwrap_or("");
    if codec.eq_ignore_ascii_case("none") {
        return false;
    }

    let has_supported_codec = contains_ascii_ignore_case(codec, "opus")
        || starts_with_ascii_ignore_case(codec, "mp4a")
        || contains_ascii_ignore_case(codec, "aac")
        || contains_ascii_ignore_case(codec, "mp3")
        || contains_ascii_ignore_case(codec, "vorbis")
        || contains_ascii_ignore_case(codec, "flac")
        || contains_ascii_ignore_case(codec, "alac")
        || contains_ascii_ignore_case(codec, "pcm")
        || contains_ascii_ignore_case(mime_type, "opus")
        || contains_ascii_ignore_case(mime_type, "mp4a")
        || contains_ascii_ignore_case(mime_type, "aac")
        || contains_ascii_ignore_case(mime_type, "mpeg")
        || contains_ascii_ignore_case(mime_type, "mp3")
        || contains_ascii_ignore_case(mime_type, "vorbis")
        || contains_ascii_ignore_case(mime_type, "flac")
        || contains_ascii_ignore_case(mime_type, "wav")
        || contains_ascii_ignore_case(mime_type, "alac");

    if starts_with_ascii_ignore_case(mime_type, "audio/") {
        return has_supported_codec
            || contains_ascii_ignore_case(mime_type, "webm")
            || contains_ascii_ignore_case(mime_type, "mp4")
            || contains_ascii_ignore_case(mime_type, "m4a")
            || contains_ascii_ignore_case(mime_type, "ogg");
    }

    // Muxed video+audio fallback only if it carries a supported audio codec.
    starts_with_ascii_ignore_case(mime_type, "video/mp4") && has_supported_codec
}

/// Scores a candidate audio format for selection under `quality`. Higher score is preferred; `None` means unsupported.
/// Ordering preference by quality tier:
/// - `High` (`높게`): `774`/`141` (256k Premium) > `251` (~160k Opus) > `140` (128k AAC) > `250` > `249` > `139` > `18`
/// - `Normal` (`보통`): `251` (~160k Opus) > `140` (128k AAC) > `250` > `249` > `139` (explicitly ranks `774`/`141` below normal audio-only so Normal never wastes 256k bandwidth) > `18`
/// - `Low` (`낮게`): `249` (~50k Opus) > `139` (48k AAC) > `250` (~70k Opus) > `140` > `251` > `18`
fn format_priority_score(fmt: &CandidateFormat, quality: AudioQuality) -> Option<(u32, u64)> {
    if fmt.url.is_empty() && fmt.signature_cipher.is_none() {
        return None;
    }
    if !is_symphonia_decodable_audio(fmt.itag, &fmt.mime_type, fmt.audio_codec.as_deref()) {
        return None;
    }

    let classify_fallback = |pref_tier: u32, audio_tier: u32| -> u32 {
        let mime = fmt.mime_type.as_str();
        let codec = fmt.audio_codec.as_deref().unwrap_or("");
        let is_audio_only = starts_with_ascii_ignore_case(mime, "audio/")
            || matches!(fmt.itag, Some(774 | 141 | 251 | 140 | 250 | 249 | 139 | 171));
        if is_audio_only {
            let is_preferred_codec = contains_ascii_ignore_case(mime, "opus")
                || contains_ascii_ignore_case(codec, "opus")
                || contains_ascii_ignore_case(mime, "mp4")
                || contains_ascii_ignore_case(mime, "m4a")
                || contains_ascii_ignore_case(mime, "mp4a")
                || starts_with_ascii_ignore_case(codec, "mp4a")
                || contains_ascii_ignore_case(codec, "aac");
            if is_preferred_codec {
                return pref_tier;
            }
            return audio_tier;
        }
        if fmt.itag == Some(18) {
            40
        } else {
            30
        }
    };

    let tier = match quality {
        AudioQuality::High => match fmt.itag {
            Some(774 | 141) => 100,
            Some(251) => 92,
            Some(140) => 90,
            Some(250) => 84,
            Some(249) => 82,
            Some(139) => 80,
            _ => classify_fallback(75, 65),
        },
        AudioQuality::Normal => match fmt.itag {
            Some(251) => 100,
            Some(140) => 95,
            Some(250) => 86,
            Some(249) => 82,
            Some(139) => 80,
            Some(774 | 141) => 50,
            _ => classify_fallback(75, 65),
        },
        AudioQuality::Low => match fmt.itag {
            Some(249) => 100,
            Some(139) => 96,
            Some(250) => 90,
            Some(140) => 80,
            Some(251) => 75,
            Some(774 | 141) => 50,
            _ => classify_fallback(65, 60),
        },
    };

    let secondary = match quality {
        AudioQuality::Low => {
            if fmt.bitrate == 0 {
                0
            } else {
                u64::MAX - fmt.bitrate
            }
        }
        AudioQuality::High | AudioQuality::Normal => fmt.bitrate,
    };

    Some((tier, secondary))
}

/// Returns all Symphonia-decodable candidate formats ordered by descending priority score for `quality`,
/// deduplicated by URL (or raw cipher URL).
fn rank_formats(formats: &[CandidateFormat], quality: AudioQuality) -> Vec<&CandidateFormat> {
    let mut scored: Vec<((u32, u64), &CandidateFormat)> = formats
        .iter()
        .filter_map(|f| format_priority_score(f, quality).map(|score| (score, f)))
        .collect();
    scored.sort_by(|(a, _), (b, _)| b.cmp(a));
    let mut seen_keys = HashSet::with_capacity(scored.len());
    scored
        .into_iter()
        .filter(|(_, f)| {
            let key = if !f.url.is_empty() {
                f.url.as_str()
            } else {
                f.signature_cipher
                    .as_ref()
                    .map(|c| c.raw_url.as_str())
                    .unwrap_or("")
            };
            seen_keys.insert(key)
        })
        .map(|(_, f)| f)
        .collect()
}

#[cfg(test)]
fn select_best_format(
    formats: &[CandidateFormat],
    quality: AudioQuality,
) -> Option<&CandidateFormat> {
    let mut best: Option<((u32, u64), &CandidateFormat)> = None;
    for f in formats {
        if let Some(score) = format_priority_score(f, quality) {
            if best
                .as_ref()
                .is_none_or(|(best_score, _)| score > *best_score)
            {
                best = Some((score, f));
            }
        }
    }
    best.map(|(_, f)| f)
}

#[derive(Clone, Copy)]
struct InnerTubeClientProfile {
    name: &'static str,
    client_name: &'static str,
    endpoint: &'static str,
    origin: &'static str,
    client_name_header: &'static str,
    client_version: &'static str,
    user_agent: &'static str,
    send_auth: bool,
    needs_visitor_data: bool,
}

const CLIENT_PROFILES: &[InnerTubeClientProfile] = &[
    // Unauthenticated mobile clients MUST NOT receive web Cookie/SAPISIDHASH headers;
    // YouTube rejects mobile /player requests carrying web SAPISIDHASH with HTTP 400.
    // ANDROID 20.10.38 returns both adaptive audio (140/139) and muxed AAC (18) in one call:
    // our multi-range probe picks 140 when unrestricted and falls back to 18 when 140 is PO-token-gated.
    InnerTubeClientProfile {
        name: "ANDROID_20",
        client_name: "ANDROID",
        endpoint: YOUTUBE_PLAYER_ENDPOINT,
        origin: YOUTUBE_ORIGIN,
        client_name_header: "3",
        client_version: "20.10.38",
        user_agent: "com.google.android.youtube/20.10.38 (Linux; U; Android 14) gzip",
        send_auth: false,
        needs_visitor_data: true,
    },
    InnerTubeClientProfile {
        name: "ANDROID",
        client_name: "ANDROID",
        endpoint: YOUTUBE_PLAYER_ENDPOINT,
        origin: YOUTUBE_ORIGIN,
        client_name_header: "3",
        client_version: "21.02.35",
        user_agent: "com.google.android.youtube/21.02.35 (Linux; U; Android 11) gzip",
        send_auth: false,
        needs_visitor_data: true,
    },
    InnerTubeClientProfile {
        name: "ANDROID_VR",
        client_name: "ANDROID_VR",
        endpoint: YOUTUBE_PLAYER_ENDPOINT,
        origin: YOUTUBE_ORIGIN,
        client_name_header: "28",
        client_version: "1.65.10",
        user_agent: "com.google.android.apps.youtube.vr.oculus/1.65.10 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip",
        send_auth: false,
        needs_visitor_data: true,
    },
    InnerTubeClientProfile {
        name: "IOS",
        client_name: "IOS",
        endpoint: YOUTUBE_PLAYER_ENDPOINT,
        origin: YOUTUBE_ORIGIN,
        client_name_header: "5",
        client_version: "21.02.3",
        user_agent: "com.google.ios.youtube/21.02.3 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)",
        send_auth: false,
        needs_visitor_data: true,
    },
    InnerTubeClientProfile {
        name: "WEB_REMIX",
        client_name: "WEB_REMIX",
        endpoint: MUSIC_PLAYER_ENDPOINT,
        origin: MUSIC_ORIGIN,
        client_name_header: "67",
        client_version: "1.20260501.01.00",
        user_agent: DESKTOP_USER_AGENT,
        send_auth: true,
        needs_visitor_data: false,
    },
];

fn build_client_context(profile: &InnerTubeClientProfile, visitor_data: Option<&str>) -> Value {
    let mut client = match profile.name {
        "ANDROID_20" => json!({
            "clientName": profile.client_name,
            "clientVersion": profile.client_version,
            "userAgent": profile.user_agent,
            "osName": "Android",
            "osVersion": "14",
            "androidSdkVersion": 34,
            "hl": "ko",
            "gl": "KR"
        }),
        "ANDROID" => json!({
            "clientName": profile.client_name,
            "clientVersion": profile.client_version,
            "userAgent": profile.user_agent,
            "osName": "Android",
            "osVersion": "11",
            "androidSdkVersion": 30,
            "hl": "ko",
            "gl": "KR"
        }),
        "ANDROID_VR" => json!({
            "clientName": profile.client_name,
            "clientVersion": profile.client_version,
            "userAgent": profile.user_agent,
            "deviceMake": "Oculus",
            "deviceModel": "Quest 3",
            "osName": "Android",
            "osVersion": "12L",
            "androidSdkVersion": 32,
            "hl": "ko",
            "gl": "KR"
        }),
        "IOS" => json!({
            "clientName": profile.client_name,
            "clientVersion": profile.client_version,
            "userAgent": profile.user_agent,
            "deviceMake": "Apple",
            "deviceModel": "iPhone16,2",
            "osName": "iPhone",
            "osVersion": "18.3.2.22D82",
            "hl": "ko",
            "gl": "KR"
        }),
        _ => json!({
            "clientName": profile.client_name,
            "clientVersion": profile.client_version,
            "hl": "ko",
            "gl": "KR"
        }),
    };

    if profile.needs_visitor_data {
        if let Some(vd) = visitor_data.filter(|s| !s.is_empty()) {
            client["visitorData"] = Value::String(vd.to_string());
        }
    }

    json!({ "client": client })
}

async fn race_with_cancel<F, T>(fut: F, cancel: &AtomicBool) -> Option<T>
where
    F: std::future::Future<Output = T>,
{
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    tokio::pin!(fut);
    let period = Duration::from_millis(40);
    let mut interval = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            res = &mut fut => return Some(res),
            _ = interval.tick() => {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
            }
        }
    }
}

async fn get_visitor_data(http: &reqwest::Client, cancel: &AtomicBool) -> Option<String> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let cache = VISITOR_DATA_CACHE.get_or_init(|| tokio::sync::Mutex::new(None));
    {
        let guard = cache.lock().await;
        if let Some(entry) = guard.as_ref() {
            if entry.fetched_at.elapsed() < VISITOR_DATA_TTL {
                return Some(entry.value.clone());
            }
        }
    }

    let fetched = fetch_visitor_data_fresh(http, cancel).await;
    if let Some(ref vd) = fetched {
        let mut guard = cache.lock().await;
        *guard = Some(CachedVisitorData {
            value: vd.clone(),
            fetched_at: Instant::now(),
        });
    }
    fetched
}

async fn fetch_visitor_data_fresh(http: &reqwest::Client, cancel: &AtomicBool) -> Option<String> {
    let ua = "com.google.android.youtube/21.02.35 (Linux; U; Android 11) gzip";
    let body = json!({
        "context": {
            "client": {
                "clientName": "ANDROID",
                "clientVersion": "21.02.35",
                "androidSdkVersion": 30,
                "osName": "Android",
                "osVersion": "11",
                "hl": "ko",
                "gl": "KR"
            }
        }
    });

    if let Some(Ok(resp)) = race_with_cancel(
        http.post(YOUTUBE_VISITOR_ID_ENDPOINT)
            .timeout(Duration::from_secs(6))
            .header(CONTENT_TYPE, "application/json")
            .header(USER_AGENT, ua)
            .header("X-YouTube-Client-Name", "3")
            .header("X-YouTube-Client-Version", "21.02.35")
            .json(&body)
            .send(),
        cancel,
    )
    .await
    {
        if resp.status().is_success() {
            if let Some(Ok(val)) = race_with_cancel(resp.json::<Value>(), cancel).await {
                if let Some(vd) = val["responseContext"]["visitorData"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                {
                    return Some(vd.to_string());
                }
            }
        }
    }

    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    // Fallback: extract visitorData token from YouTube's lightweight sw.js_data endpoint.
    static RE_VD: OnceLock<Regex> = OnceLock::new();
    let re = RE_VD.get_or_init(|| Regex::new(r#""(Cg[A-Za-z0-9_%-]{15,})""#).unwrap());
    if let Some(Ok(resp)) = race_with_cancel(
        http.get(YOUTUBE_SW_JS_DATA_URL)
            .timeout(Duration::from_secs(6))
            .header(USER_AGENT, DESKTOP_USER_AGENT)
            .send(),
        cancel,
    )
    .await
    {
        if resp.status().is_success() {
            if let Some(Ok(text)) = race_with_cancel(resp.text(), cancel).await {
                if let Some(cap) = re.captures(&text).and_then(|c| c.get(1)) {
                    return Some(cap.as_str().to_string());
                }
            }
        }
    }

    None
}

fn build_authorization_header(cookie: &str, origin: &str) -> Option<String> {
    let sapisid = extract_sapisid(cookie)?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Some(build_authorization_header_at(cookie, &sapisid, origin, ts))
}

fn build_authorization_header_at(
    cookie: &str,
    sapisid: &str,
    origin: &str,
    timestamp_secs: u64,
) -> String {
    let mut out = String::with_capacity(200);
    write_sapisidhash_scheme(&mut out, "SAPISIDHASH", sapisid, origin, timestamp_secs);
    if let Some(p1) = find_cookie_value(cookie, "__Secure-1PAPISID") {
        out.push(' ');
        write_sapisidhash_scheme(&mut out, "SAPISID1PHASH", p1, origin, timestamp_secs);
    }
    if let Some(p3) = find_cookie_value(cookie, "__Secure-3PAPISID") {
        out.push(' ');
        write_sapisidhash_scheme(&mut out, "SAPISID3PHASH", p3, origin, timestamp_secs);
    }
    out
}

#[derive(Debug, Default)]
struct ParsedPlayerMetadata {
    title: String,
    artist: String,
    duration_ms: u64,
    thumbnail_url: Option<String>,
    loudness_db: Option<f32>,
    playback_tracking: Option<PlaybackTracking>,
}

fn parse_player_metadata(json: &Value) -> ParsedPlayerMetadata {
    let details = &json["videoDetails"];
    let title = details["title"].as_str().unwrap_or("").trim().to_string();
    let artist = details["author"]
        .as_str()
        .unwrap_or("")
        .trim()
        .trim_end_matches(" - Topic")
        .to_string();
    let duration_ms = details["lengthSeconds"]
        .as_str()
        .and_then(|s| s.parse::<u64>().ok())
        .or_else(|| details["lengthSeconds"].as_u64())
        .map(|s| s.saturating_mul(1000))
        .unwrap_or(0);

    let thumbnail_url = details["thumbnail"]["thumbnails"]
        .as_array()
        .and_then(|arr| arr.last())
        .and_then(|t| t["url"].as_str())
        .map(ToString::to_string);

    let loudness_db = json["playerConfig"]["audioConfig"]["loudnessDb"]
        .as_f64()
        .filter(|v| v.is_finite())
        .map(|v| v as f32);

    let pt = &json["playbackTracking"];
    let playback_url = pt["videostatsPlaybackUrl"]["baseUrl"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let watchtime_url = pt["videostatsWatchtimeUrl"]["baseUrl"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let playback_tracking = if playback_url.is_some() || watchtime_url.is_some() {
        Some(PlaybackTracking {
            playback_url,
            watchtime_url,
        })
    } else {
        None
    };

    ParsedPlayerMetadata {
        title,
        artist,
        duration_ms,
        thumbnail_url,
        loudness_db,
        playback_tracking,
    }
}

fn parse_signature_cipher(raw: &str) -> Option<SignatureCipher> {
    let mut raw_url = None;
    let mut sp = None;
    let mut sig = None;
    for (k, v) in form_urlencoded::parse(raw.as_bytes()) {
        match k.as_ref() {
            "url" if !v.is_empty() => raw_url = Some(v.into_owned()),
            "sp" if !v.is_empty() => sp = Some(v.into_owned()),
            "s" if !v.is_empty() => sig = Some(v.into_owned()),
            _ => {}
        }
    }
    Some(SignatureCipher {
        raw_url: raw_url?,
        sp: sp.unwrap_or_else(|| "sig".to_string()),
        sig: sig.unwrap_or_default(),
    })
}

fn extract_candidate_formats(json: &Value, include_cipher: bool) -> Vec<CandidateFormat> {
    let mut out = Vec::new();
    let sd = &json["streamingData"];
    for array_key in ["adaptiveFormats", "formats"] {
        let Some(items) = sd[array_key].as_array() else {
            continue;
        };
        for item in items {
            let direct_url = item["url"]
                .as_str()
                .filter(|u| !u.is_empty() && is_allowed_stream_url(u));
            let raw_cipher = if include_cipher {
                item["signatureCipher"]
                    .as_str()
                    .or_else(|| item["cipher"].as_str())
                    .filter(|s| !s.is_empty())
            } else {
                None
            };
            if direct_url.is_none() && raw_cipher.is_none() {
                continue;
            }
            // Filter out video-only / unsupported formats BEFORE parsing signatureCipher
            // or allocating Strings (~75-85% of adaptiveFormats entries are video-only).
            let mime_str = item["mimeType"].as_str().unwrap_or("");
            let itag = item["itag"].as_u64().map(|v| v as u32);
            let audio_codec_str = parse_codecs_from_mime(mime_str);
            if !is_symphonia_decodable_audio(itag, mime_str, audio_codec_str) {
                continue;
            }

            let cipher = raw_cipher
                .and_then(parse_signature_cipher)
                .filter(|sc| is_allowed_stream_url(&sc.raw_url));
            if direct_url.is_none() && cipher.is_none() {
                continue;
            }
            let bitrate = item["averageBitrate"]
                .as_u64()
                .or_else(|| item["bitrate"].as_u64())
                .unwrap_or(0);
            let content_length = item["contentLength"]
                .as_str()
                .and_then(|s| s.parse::<u64>().ok())
                .or_else(|| item["contentLength"].as_u64());
            let approx_duration_ms = item["approxDurationMs"]
                .as_str()
                .and_then(|s| s.parse::<u64>().ok())
                .or_else(|| item["approxDurationMs"].as_u64());

            out.push(CandidateFormat {
                itag,
                url: direct_url.unwrap_or("").to_string(),
                signature_cipher: cipher,
                mime_type: mime_str.to_string(),
                audio_codec: audio_codec_str.map(ToString::to_string),
                bitrate,
                content_length,
                approx_duration_ms,
            });
        }
    }
    out
}

fn parse_codecs_from_mime(mime: &str) -> Option<&str> {
    const NEEDLE: &[u8] = b"codecs=";
    let bytes = mime.as_bytes();
    let idx = bytes
        .windows(NEEDLE.len())
        .position(|w| w.eq_ignore_ascii_case(NEEDLE))?;
    let rest = &mime[idx + NEEDLE.len()..];
    let trimmed = rest.trim_start_matches(['"', '\'']);
    let end = trimmed
        .find(['"', '\'', ';'])
        .unwrap_or(trimmed.len());
    let codec = trimmed[..end].trim();
    if codec.is_empty() {
        None
    } else {
        Some(codec)
    }
}

enum InnerTubeFetchResult {
    Json(Value),
    HttpError,
    NetworkError(String),
    Cancelled,
}

async fn post_innertube_player(
    http: &reqwest::Client,
    profile: &InnerTubeClientProfile,
    video_id: &str,
    cookie: &str,
    visitor_data: Option<&str>,
    cancel: &AtomicBool,
) -> InnerTubeFetchResult {
    if cancel.load(Ordering::Relaxed) {
        return InnerTubeFetchResult::Cancelled;
    }
    let body = json!({
        "videoId": video_id,
        "context": build_client_context(profile, visitor_data),
        "contentCheckOk": true,
        "racyCheckOk": true,
    });

    let mut req = http
        .post(profile.endpoint)
        .timeout(Duration::from_secs(10))
        .header(CONTENT_TYPE, "application/json")
        .header(USER_AGENT, profile.user_agent)
        .header("X-YouTube-Client-Name", profile.client_name_header)
        .header("X-YouTube-Client-Version", profile.client_version)
        .json(&body);

    if profile.needs_visitor_data {
        if let Some(vd) = visitor_data.filter(|s| !s.is_empty()) {
            req = req.header("X-Goog-Visitor-Id", vd);
        }
    }

    if profile.send_auth {
        req = req
            .header(ORIGIN, profile.origin)
            .header("X-Origin", profile.origin)
            .header(REFERER, format!("{}/watch?v={video_id}", profile.origin));
        if !cookie.is_empty() {
            req = req.header(COOKIE, cookie).header("X-Goog-AuthUser", "0");
            if let Some(auth) = build_authorization_header(cookie, profile.origin) {
                req = req.header(AUTHORIZATION, auth);
            }
        }
    }

    let resp = match race_with_cancel(req.send(), cancel).await {
        None => return InnerTubeFetchResult::Cancelled,
        Some(Ok(r)) => r,
        Some(Err(err)) => return InnerTubeFetchResult::NetworkError(err.to_string()),
    };
    let status = resp.status();
    if !status.is_success() {
        log::debug!(
            "InnerTube {} /player returned HTTP {}",
            profile.name,
            status.as_u16()
        );
        return InnerTubeFetchResult::HttpError;
    }
    match race_with_cancel(resp.json::<Value>(), cancel).await {
        None => InnerTubeFetchResult::Cancelled,
        Some(Ok(val)) => InnerTubeFetchResult::Json(val),
        Some(Err(err)) => InnerTubeFetchResult::NetworkError(err.to_string()),
    }
}

/// Computes secondary (mid + near-end) 2-byte HTTP Range probe offsets for a stream of `total` bytes.
/// Checking mid (~50%) + near-end (~95%) catches YouTube GVS PO-token / SABR gating where `bytes=0-1`
/// succeeds (HTTP 206) while subsequent byte ranges return HTTP 403 Forbidden, without risking
/// HTTP 416 if a provider's reported length is slightly approximate.
fn secondary_probe_ranges(total: u64) -> Vec<(u64, u64)> {
    if total >= 4096 {
        let mid = total / 2;
        let tail = ((total / 100) * 95).min(total - 2).max(mid + 2);
        vec![(mid, mid + 1), (tail, tail + 1)]
    } else if total >= 4 {
        let tail = total - 2;
        vec![(tail, tail + 1)]
    } else {
        Vec::new()
    }
}

fn parse_probe_headers(headers: &[(String, String)]) -> Vec<(HeaderName, HeaderValue)> {
    let mut parsed = Vec::with_capacity(headers.len());
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("range") || k.eq_ignore_ascii_case("accept-encoding") {
            continue;
        }
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            parsed.push((name, val));
        }
    }
    parsed
}

#[derive(Debug, Clone)]
struct ProbedStream {
    content_length: Option<u64>,
    initial_chunk: Option<Arc<Vec<u8>>>,
}

#[derive(Debug, Clone, Copy)]
enum ProbeFail {
    Rejected,
    Cancelled,
}

async fn probe_byte_range(
    http: &reqwest::Client,
    url: &str,
    headers: &[(HeaderName, HeaderValue)],
    start: u64,
    end: u64,
    cancel: &AtomicBool,
) -> Result<Option<u64>, ProbeFail> {
    // Fast-fail on HTTP 4xx/5xx rejections (e.g. 403 PO-token gating), but retry once on
    // transient CDN timeouts / connection resets which occasionally occur on tail ranges.
    const TIMEOUTS_SECS: [u64; 2] = [5, 10];
    for (attempt, &timeout_secs) in TIMEOUTS_SECS.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(ProbeFail::Cancelled);
        }
        let mut req = http
            .get(url)
            .timeout(Duration::from_secs(timeout_secs))
            .header(RANGE, format_range_header(start, end));

        for (name, val) in headers {
            req = req.header(name.clone(), val.clone());
        }

        let mut resp = match race_with_cancel(req.send(), cancel).await {
            None => return Err(ProbeFail::Cancelled),
            Some(Ok(r)) => r,
            Some(Err(err)) => {
                log::debug!(
                    "Stream range probe bytes={start}-{end} network error (attempt {}): {err}",
                    attempt + 1
                );
                continue;
            }
        };
        let status = resp.status();
        if status != StatusCode::PARTIAL_CONTENT && status != StatusCode::OK {
            log::debug!(
                "Stream range probe bytes={start}-{end} rejected with HTTP {}",
                status.as_u16()
            );
            return Err(ProbeFail::Rejected);
        }

        let total = if status == StatusCode::PARTIAL_CONTENT {
            let Some(info) = resp
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_content_range)
                .filter(|info| info.end.is_some() && info.start == start)
            else {
                return Err(ProbeFail::Rejected);
            };
            info.total
        } else {
            resp.headers()
                .get(CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok())
        };

        // Drain the tiny 2-byte 206 body (hard-capped at 64 bytes) so hyper returns the warm TLS
        // keep-alive socket to the pool (never drain an unbounded body).
        if status == StatusCode::PARTIAL_CONTENT
            && resp.content_length().is_some_and(|len| len <= 64)
        {
            let mut drained = 0usize;
            loop {
                match race_with_cancel(resp.chunk(), cancel).await {
                    None => return Err(ProbeFail::Cancelled),
                    Some(Ok(Some(piece))) => {
                        drained = drained.saturating_add(piece.len());
                        if drained > 64 {
                            return Err(ProbeFail::Rejected);
                        }
                    }
                    Some(Ok(None)) | Some(Err(_)) => break,
                }
            }
        }
        return Ok(total);
    }
    Err(ProbeFail::Rejected)
}

/// Probes byte 0 while pre-warming Chunk 0 (up to 256 KiB) in the same HTTP 206 request so
/// `HttpRangeMediaSource` starts decoding immediately with zero extra CDN round-trip.
async fn fetch_initial_chunk_probe(
    http: &reqwest::Client,
    url: &str,
    headers: &[(HeaderName, HeaderValue)],
    known_len: Option<u64>,
    cancel: &AtomicBool,
) -> Result<(Option<u64>, Option<Arc<Vec<u8>>>), ProbeFail> {
    let end = match known_len {
        Some(total) if total > 0 => (CHUNK_SIZE as u64 - 1).min(total - 1),
        _ => CHUNK_SIZE as u64 - 1,
    };
    const TIMEOUTS_SECS: [u64; 2] = [6, 12];
    for (attempt, &timeout_secs) in TIMEOUTS_SECS.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(ProbeFail::Cancelled);
        }
        let mut req = http
            .get(url)
            .timeout(Duration::from_secs(timeout_secs))
            .header(RANGE, format_range_header(0, end));

        for (name, val) in headers {
            req = req.header(name.clone(), val.clone());
        }

        let mut resp = match race_with_cancel(req.send(), cancel).await {
            None => return Err(ProbeFail::Cancelled),
            Some(Ok(r)) => r,
            Some(Err(err)) => {
                log::debug!(
                    "Initial chunk probe bytes=0-{end} network error (attempt {}): {err}",
                    attempt + 1
                );
                continue;
            }
        };
        let status = resp.status();
        if status != StatusCode::PARTIAL_CONTENT && status != StatusCode::OK {
            log::debug!(
                "Initial chunk probe bytes=0-{end} rejected with HTTP {}",
                status.as_u16()
            );
            return Err(ProbeFail::Rejected);
        }

        if status == StatusCode::OK {
            let total = resp
                .headers()
                .get(CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok());
            // Do not buffer an unbounded 200 OK body inside the probe; let HttpRangeMediaSource handle it.
            return Ok((total, None));
        }

        let Some(cr_info) = resp
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range)
            .filter(|info| info.end.is_some() && info.start == 0)
        else {
            log::debug!("Initial chunk probe rejected: missing or mismatched Content-Range");
            return Err(ProbeFail::Rejected);
        };
        if resp.content_length().is_some_and(|n| n > CHUNK_SIZE as u64) {
            log::debug!("Initial chunk probe rejected: Content-Length exceeds CHUNK_SIZE");
            return Err(ProbeFail::Rejected);
        }
        let discovered_total = cr_info.total;
        let effective_total = discovered_total.or(known_len);
        let expected_len = effective_total
            .filter(|&t| t > 0)
            .map(|total| (end.min(total - 1) + 1) as usize);
        let cap_hint = resp
            .content_length()
            .map(|n| n as usize)
            .or(expected_len)
            .unwrap_or(CHUNK_SIZE)
            .min(CHUNK_SIZE);
        let mut buf = Vec::with_capacity(cap_hint);
        let mut failed = false;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(ProbeFail::Cancelled);
            }
            match race_with_cancel(resp.chunk(), cancel).await {
                None => return Err(ProbeFail::Cancelled),
                Some(Ok(Some(piece))) => {
                    if buf.len().saturating_add(piece.len()) > CHUNK_SIZE {
                        log::debug!(
                            "Initial chunk probe rejected: oversized 206 body (> {CHUNK_SIZE} bytes)"
                        );
                        return Err(ProbeFail::Rejected);
                    }
                    buf.extend_from_slice(&piece);
                }
                Some(Ok(None)) => break,
                Some(Err(err)) => {
                    log::debug!(
                        "Initial chunk probe body error (attempt {}): {err}",
                        attempt + 1
                    );
                    failed = true;
                    break;
                }
            }
        }
        if failed {
            continue;
        }
        if let Some(exp) = expected_len {
            if buf.len() < exp {
                log::debug!(
                    "Initial chunk probe truncated (attempt {}): got {} of {exp} bytes",
                    attempt + 1,
                    buf.len()
                );
                continue;
            }
        }
        let resolved_total =
            discovered_total.or((buf.len() < CHUNK_SIZE).then_some(buf.len() as u64));
        let chunk = (!buf.is_empty()).then(|| Arc::new(buf));
        return Ok((resolved_total, chunk));
    }
    Err(ProbeFail::Rejected)
}

/// Probes an audio stream URL across Chunk 0 (`0..256 KiB`), middle (~50%), and tail (~95%)
/// byte ranges to verify it does not return HTTP 403/410 mid-stream (e.g., PO-token gated formats),
/// while simultaneously pre-warming Chunk 0 so playback starts in a single CDN RTT instead of 3.
async fn probe_stream_url(
    http: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
    known_len: Option<u64>,
    cancel: &AtomicBool,
) -> Result<Option<ProbedStream>, ResolveError> {
    check_cancelled(cancel)?;
    if !is_allowed_stream_url(url) {
        log::warn!("Blocked stream probe to disallowed URL");
        return Ok(None);
    }
    probe_stream_url_unchecked(http, url, headers, known_len, cancel).await
}

async fn probe_stream_url_unchecked(
    http: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
    known_len: Option<u64>,
    cancel: &AtomicBool,
) -> Result<Option<ProbedStream>, ResolveError> {
    check_cancelled(cancel)?;
    let parsed_headers = parse_probe_headers(headers);

    let res: Result<ProbedStream, ProbeFail> = async {
        if let Some(t) = known_len.filter(|&n| n >= 4) {
            let extra = secondary_probe_ranges(t);
            match extra.as_slice() {
                [(m0, m1), (e0, e1)] => {
                    // Fire Chunk 0 + mid + tail concurrently: succeeds in 1 RTT on happy path and
                    // aborts immediately via `try_join!` if any range returns HTTP 403/410.
                    let ((discovered, chunk0), _, _) = tokio::try_join!(
                        fetch_initial_chunk_probe(http, url, &parsed_headers, Some(t), cancel),
                        probe_byte_range(http, url, &parsed_headers, *m0, *m1, cancel),
                        probe_byte_range(http, url, &parsed_headers, *e0, *e1, cancel),
                    )?;
                    Ok(ProbedStream {
                        content_length: discovered.or(Some(t)),
                        initial_chunk: chunk0,
                    })
                }
                [(e0, e1)] => {
                    let ((discovered, chunk0), _) = tokio::try_join!(
                        fetch_initial_chunk_probe(http, url, &parsed_headers, Some(t), cancel),
                        probe_byte_range(http, url, &parsed_headers, *e0, *e1, cancel),
                    )?;
                    Ok(ProbedStream {
                        content_length: discovered.or(Some(t)),
                        initial_chunk: chunk0,
                    })
                }
                _ => {
                    let (discovered, chunk0) =
                        fetch_initial_chunk_probe(http, url, &parsed_headers, Some(t), cancel)
                            .await?;
                    Ok(ProbedStream {
                        content_length: discovered.or(Some(t)),
                        initial_chunk: chunk0,
                    })
                }
            }
        } else {
            let (discovered, chunk0) =
                fetch_initial_chunk_probe(http, url, &parsed_headers, known_len, cancel).await?;
            let total = discovered.or(known_len);
            if let Some(t) = total {
                let extra = secondary_probe_ranges(t);
                match extra.as_slice() {
                    [(m0, m1), (e0, e1)] => {
                        tokio::try_join!(
                            probe_byte_range(http, url, &parsed_headers, *m0, *m1, cancel),
                            probe_byte_range(http, url, &parsed_headers, *e0, *e1, cancel),
                        )?;
                    }
                    [(e0, e1)] => {
                        probe_byte_range(http, url, &parsed_headers, *e0, *e1, cancel).await?;
                    }
                    _ => {}
                }
            }
            Ok(ProbedStream {
                content_length: total,
                initial_chunk: chunk0,
            })
        }
    }
    .await;

    match res {
        Ok(probed) => Ok(Some(probed)),
        Err(ProbeFail::Rejected) => Ok(None),
        Err(ProbeFail::Cancelled) => Err(ResolveError::Cancelled),
    }
}

fn check_cancelled(cancel: &AtomicBool) -> Result<(), ResolveError> {
    if cancel.load(Ordering::Relaxed) {
        Err(ResolveError::Cancelled)
    } else {
        Ok(())
    }
}

/// Returns whether `cookie` looks like a real signed-in Google session (carrying `SID` /
/// `__Secure-3PSID` / `__Secure-1PSID` / `HSID` / `SSID` alongside `SAPISID`), so synthetic
/// or unauthenticated cookie strings skip the `WEB_REMIX_HQ` bootstrap without wasting seconds.
fn has_signed_in_session_cookies(cookie: &str) -> bool {
    find_cookie_value(cookie, "SAPISID").is_some()
        && ["SID", "__Secure-3PSID", "__Secure-1PSID", "HSID", "SSID"]
            .iter()
            .any(|name| find_cookie_value(cookie, name).is_some())
}

async fn try_resolve_web_remix_premium(
    http: &reqwest::Client,
    video_id: &str,
    cookie: &str,
    sapisid: &str,
    quality: AudioQuality,
    cancel: &AtomicBool,
) -> Result<(Option<ResolvedAudio>, Option<ParsedPlayerMetadata>), ResolveError> {
    check_cancelled(cancel)?;
    if !has_signed_in_session_cookies(cookie) {
        return Ok((None, None));
    }
    let Some(session) =
        cipher::get_web_remix_session(http, cookie, sapisid, video_id, cancel).await
    else {
        check_cancelled(cancel)?;
        return Ok((None, None));
    };
    if !session.logged_in {
        return Ok((None, None));
    }
    check_cancelled(cancel)?;

    let cached_pot = cipher::cached_session_po_token(sapisid);
    let effective_vd = cached_pot
        .as_ref()
        .and_then(|p| p.visitor_data.as_deref())
        .or(session.visitor_data.as_deref());

    let mut client = json!({
        "clientName": "WEB_REMIX",
        "clientVersion": session.client_version,
        "hl": "ko",
        "gl": "KR",
    });
    if let Some(vd) = effective_vd.filter(|s| !s.is_empty()) {
        client["visitorData"] = Value::String(vd.to_string());
    }

    let mut content_playback_ctx = json!({
        "html5Preference": "HTML5_PREF_WANTS",
    });
    if let Some(sts) = session.signature_timestamp {
        content_playback_ctx["signatureTimestamp"] = json!(sts);
    }

    let mut body = json!({
        "videoId": video_id,
        "context": { "client": client },
        "playbackContext": {
            "contentPlaybackContext": content_playback_ctx
        },
        "contentCheckOk": true,
        "racyCheckOk": true,
    });
    if let Some(ref pot) = cached_pot {
        body["serviceIntegrityDimensions"] = json!({ "poToken": pot.po_token });
    }

    let mut req = http
        .post(MUSIC_PLAYER_ENDPOINT)
        .timeout(Duration::from_secs(10))
        .header(CONTENT_TYPE, "application/json")
        .header(USER_AGENT, DESKTOP_USER_AGENT)
        .header(ORIGIN, MUSIC_ORIGIN)
        .header("X-Origin", MUSIC_ORIGIN)
        .header(REFERER, format!("{MUSIC_ORIGIN}/watch?v={video_id}"))
        .header("X-YouTube-Client-Name", "67")
        .header("X-YouTube-Client-Version", &session.client_version)
        .header(COOKIE, cookie)
        .header("X-Goog-AuthUser", &session.session_index)
        .json(&body);

    if let Some(vd) = effective_vd.filter(|s| !s.is_empty()) {
        req = req.header("X-Goog-Visitor-Id", vd);
    }
    if let Some(ref page_id) = session.delegated_session_id {
        req = req.header("X-Goog-PageId", page_id);
    }
    if let Some(auth) = build_authorization_header(cookie, MUSIC_ORIGIN) {
        req = req.header(AUTHORIZATION, auth);
    }

    let resp = match race_with_cancel(req.send(), cancel).await {
        None => return Err(ResolveError::Cancelled),
        Some(Ok(r)) if r.status().is_success() => r,
        Some(Ok(r)) => {
            log::debug!("Authenticated WEB_REMIX /player HTTP {}", r.status().as_u16());
            return Ok((None, None));
        }
        Some(Err(err)) => {
            log::debug!("Authenticated WEB_REMIX /player error: {err}");
            return Ok((None, None));
        }
    };

    let json = match race_with_cancel(resp.json::<Value>(), cancel).await {
        None => return Err(ResolveError::Cancelled),
        Some(Ok(val)) => val,
        Some(Err(_)) => return Ok((None, None)),
    };

    let meta = parse_player_metadata(&json);
    let status = json["playabilityStatus"]["status"].as_str().unwrap_or("");
    if status != "OK" {
        log::debug!(
            "Authenticated WEB_REMIX playability status={} reason={:?}",
            status,
            json["playabilityStatus"]["reason"].as_str()
        );
        return Ok((None, Some(meta)));
    }

    let candidates = extract_candidate_formats(&json, true);
    let ranked = rank_formats(&candidates, quality);
    if ranked.is_empty() {
        return Ok((None, Some(meta)));
    }

    let stream_headers = vec![
        ("User-Agent".to_string(), DESKTOP_USER_AGENT.to_string()),
        ("Origin".to_string(), MUSIC_ORIGIN.to_string()),
        ("Referer".to_string(), format!("{MUSIC_ORIGIN}/")),
    ];

    let mut any_deciphered = false;
    for candidate in ranked {
        check_cancelled(cancel)?;
        let raw_url = if let Some(ref sc) = candidate.signature_cipher {
            match cipher::decipher_stream_url(&session, &sc.raw_url, &sc.sp, &sc.sig, cancel).await {
                Ok(u) => {
                    any_deciphered = true;
                    u
                }
                Err(err) => {
                    check_cancelled(cancel)?;
                    log::debug!(
                        "WEB_REMIX decipher failed for itag={:?}: {err}",
                        candidate.itag
                    );
                    continue;
                }
            }
        } else if candidate.url.contains("&n=") || candidate.url.contains("?n=") {
            match cipher::decipher_stream_url(&session, &candidate.url, "", "", cancel).await {
                Ok(u) => {
                    any_deciphered = true;
                    u
                }
                Err(_) => {
                    check_cancelled(cancel)?;
                    candidate.url.clone()
                }
            }
        } else {
            candidate.url.clone()
        };

        if !is_allowed_stream_url(&raw_url) {
            log::warn!(
                "WEB_REMIX_HQ decipher produced disallowed stream URL for itag={:?}; skipping",
                candidate.itag
            );
            continue;
        }

        let final_url = if let Some(ref pot) = cached_pot {
            cipher::attach_po_token_to_url(&raw_url, &pot.po_token)
        } else {
            raw_url
        };

        if let Some(probed) =
            probe_stream_url(http, &final_url, &stream_headers, candidate.content_length, cancel)
                .await?
        {
            let duration_ms = meta
                .duration_ms
                .max(candidate.approx_duration_ms.unwrap_or(0));
            let content_length = probed.content_length.or(candidate.content_length);
            log::info!(
                "Resolved {video_id} via InnerTube WEB_REMIX_HQ quality={quality:?} itag={:?} bitrate={}kbps mime={:?} len={:?}",
                candidate.itag,
                candidate.bitrate / 1000,
                candidate.mime_type,
                content_length
            );
            return Ok((
                Some(ResolvedAudio {
                    video_id: video_id.to_string(),
                    url: final_url,
                    headers: stream_headers,
                    title: meta.title,
                    artist: meta.artist,
                    duration_ms,
                    thumbnail_url: meta.thumbnail_url,
                    itag: candidate.itag,
                    bitrate: candidate.bitrate,
                    mime_type: Some(candidate.mime_type.clone()),
                    content_length,
                    initial_chunk: probed.initial_chunk,
                    loudness_db: meta.loudness_db,
                    playback_tracking: meta.playback_tracking,
                    source: ResolveSource::InnerTube("WEB_REMIX_HQ"),
                }),
                None,
            ));
        }

        log::debug!(
            "WEB_REMIX_HQ candidate itag={:?} ({}kbps) failed multi-range probe; trying next",
            candidate.itag,
            candidate.bitrate / 1000
        );
    }

    if any_deciphered && cached_pot.is_some() {
        cipher::invalidate_session_po_token();
    }

    Ok((None, Some(meta)))
}

/// Resolves the best Symphonia-decodable audio stream + metadata + playbackTracking for `video_id`.
/// Stage 1 (Premium 256 kbps fast path): Authenticated `WEB_REMIX` `/player` + embedded QuickJS `base.js`
/// decipherer (`itag 774` Opus 256k / `itag 141` AAC 256k > `251` > `140`) with 0%/50%/95% HTTP 206 probe.
/// Stage 2 (Fallback): Direct InnerTube mobile `/player` (`ANDROID_20`, `ANDROID`, `ANDROID_VR`, `IOS`, `WEB_REMIX`).
/// Stage 3 (Resilient fallback): `yt-dlp` subprocess.
pub async fn resolve_audio_stream(
    http: &reqwest::Client,
    video_id: &str,
    cookie: &str,
    quality: AudioQuality,
    cancel: &AtomicBool,
) -> Result<ResolvedAudio, ResolveError> {
    check_cancelled(cancel)?;
    if !is_video_id(video_id) {
        return Err(ResolveError::Unavailable(ERR_UNAVAILABLE.to_string()));
    }
    let Some(sapisid) = extract_sapisid(cookie) else {
        return Err(ResolveError::NeedAccount);
    };

    // Stage 1: Authenticated WEB_REMIX path (supports all quality tiers: 774/141, 251/140, 249/139/250).
    let (hq_resolved, mut web_remix_meta) =
        try_resolve_web_remix_premium(http, video_id, cookie, &sapisid, quality, cancel).await?;
    if let Some(resolved) = hq_resolved {
        return Ok(resolved);
    }

    let visitor_data = get_visitor_data(http, cancel).await;
    check_cancelled(cancel)?;

    let mut network_failures = 0usize;
    let mut last_playability_reason: Option<String> = None;

    for profile in CLIENT_PROFILES {
        check_cancelled(cancel)?;

        let json = match post_innertube_player(
            http,
            profile,
            video_id,
            cookie,
            visitor_data.as_deref(),
            cancel,
        )
        .await
        {
            InnerTubeFetchResult::Json(val) => val,
            InnerTubeFetchResult::HttpError => continue,
            InnerTubeFetchResult::Cancelled => return Err(ResolveError::Cancelled),
            InnerTubeFetchResult::NetworkError(err) => {
                log::debug!("InnerTube {} request failed: {err}", profile.name);
                network_failures += 1;
                continue;
            }
        };

        let meta = parse_player_metadata(&json);

        let status = json["playabilityStatus"]["status"].as_str().unwrap_or("");
        if status != "OK" {
            if let Some(reason) = json["playabilityStatus"]["reason"].as_str() {
                last_playability_reason = Some(reason.to_string());
            }
            log::debug!(
                "InnerTube {} playability status={} reason={:?}",
                profile.name,
                status,
                last_playability_reason
            );
            if profile.name == "WEB_REMIX" {
                web_remix_meta = Some(meta);
            }
            continue;
        }

        let candidates = extract_candidate_formats(&json, false);
        let ranked = rank_formats(&candidates, quality);
        if ranked.is_empty() {
            log::debug!(
                "InnerTube {} returned no direct Symphonia-decodable audio format",
                profile.name
            );
            if profile.name == "WEB_REMIX" {
                web_remix_meta = Some(meta);
            }
            continue;
        }

        let mut stream_headers = vec![("User-Agent".to_string(), profile.user_agent.to_string())];
        if profile.send_auth {
            stream_headers.push(("Origin".to_string(), profile.origin.to_string()));
            stream_headers.push((
                "Referer".to_string(),
                format!("{}/watch?v={video_id}", profile.origin),
            ));
            if !cookie.is_empty() {
                stream_headers.push(("Cookie".to_string(), cookie.to_string()));
            }
        }

        let mut selected: Option<(&CandidateFormat, ProbedStream)> = None;
        for candidate in ranked {
            check_cancelled(cancel)?;
            if let Some(probed) = probe_stream_url(
                http,
                &candidate.url,
                &stream_headers,
                candidate.content_length,
                cancel,
            )
            .await?
            {
                selected = Some((candidate, probed));
                break;
            }
            log::debug!(
                "InnerTube {} candidate itag={:?} failed multi-range probe; trying next format",
                profile.name,
                candidate.itag
            );
        }

        let Some((best, probed)) = selected else {
            log::debug!(
                "InnerTube {} had no candidate surviving multi-range probe; trying next client",
                profile.name
            );
            if profile.name == "WEB_REMIX" {
                web_remix_meta = Some(meta);
            }
            continue;
        };

        let content_length = probed.content_length.or(best.content_length);
        let mut resolved = ResolvedAudio {
            video_id: video_id.to_string(),
            url: best.url.clone(),
            headers: stream_headers,
            title: meta.title,
            artist: meta.artist,
            duration_ms: meta
                .duration_ms
                .max(best.approx_duration_ms.unwrap_or(0)),
            thumbnail_url: meta.thumbnail_url,
            itag: best.itag,
            bitrate: best.bitrate,
            mime_type: Some(best.mime_type.clone()),
            content_length,
            initial_chunk: probed.initial_chunk,
            loudness_db: meta.loudness_db,
            playback_tracking: meta.playback_tracking,
            source: ResolveSource::InnerTube(profile.name),
        };

        // Fetch WEB_REMIX metadata & playbackTracking if a mobile client omitted them.
        if profile.name != "WEB_REMIX" {
            backfill_web_remix_metadata(
                http,
                video_id,
                cookie,
                web_remix_meta.take(),
                &mut resolved,
                true,
                cancel,
            )
            .await;
            check_cancelled(cancel)?;
        }

        log::info!(
            "Resolved {video_id} via InnerTube {} quality={quality:?} itag={:?} bitrate={}kbps len={:?}",
            profile.name,
            best.itag,
            best.bitrate / 1000,
            content_length
        );

        return Ok(resolved);
    }

    check_cancelled(cancel)?;

    // Resilient fallback: yt-dlp (unauthenticated Android/VR first, then cookie-authenticated).
    log::info!("Direct InnerTube failed for {video_id}; falling back to yt-dlp");
    match resolve_via_yt_dlp(http, video_id, cookie, quality, cancel).await {
        Ok(mut resolved) => {
            backfill_web_remix_metadata(
                http,
                video_id,
                cookie,
                web_remix_meta.take(),
                &mut resolved,
                true,
                cancel,
            )
            .await;
            check_cancelled(cancel)?;
            Ok(resolved)
        }
        Err(ResolveError::Cancelled) => Err(ResolveError::Cancelled),
        Err(ytdlp_err) => {
            log::warn!("yt-dlp fallback also failed for {video_id}: {ytdlp_err:?}");
            if network_failures == CLIENT_PROFILES.len() {
                Err(ResolveError::Offline(ERR_OFFLINE.to_string()))
            } else {
                Err(ResolveError::Unavailable(ERR_UNAVAILABLE.to_string()))
            }
        }
    }
}

/// Explicitly resolves via `yt-dlp` (used by `engine.rs` if a previously-probed direct stream
/// later fails with HTTP 403/410 or probe error).
pub async fn resolve_via_yt_dlp_only(
    http: &reqwest::Client,
    video_id: &str,
    cookie: &str,
    quality: AudioQuality,
    cancel: &AtomicBool,
) -> Result<ResolvedAudio, ResolveError> {
    check_cancelled(cancel)?;
    if !is_video_id(video_id) {
        return Err(ResolveError::Unavailable(ERR_UNAVAILABLE.to_string()));
    }
    let mut resolved = resolve_via_yt_dlp(http, video_id, cookie, quality, cancel).await?;
    backfill_web_remix_metadata(http, video_id, cookie, None, &mut resolved, false, cancel).await;
    check_cancelled(cancel)?;
    Ok(resolved)
}

async fn backfill_web_remix_metadata(
    http: &reqwest::Client,
    video_id: &str,
    cookie: &str,
    cached: Option<ParsedPlayerMetadata>,
    resolved: &mut ResolvedAudio,
    check_empty_title: bool,
    cancel: &AtomicBool,
) {
    let needs_tracking = resolved
        .playback_tracking
        .as_ref()
        .is_none_or(PlaybackTracking::is_empty);
    let needs_title = check_empty_title && resolved.title.is_empty();
    if !needs_tracking && !needs_title && resolved.loudness_db.is_some() {
        return;
    }
    let Some(wr) = fetch_or_use_web_remix(http, video_id, cookie, cached, cancel).await else {
        return;
    };
    if needs_tracking {
        resolved.playback_tracking = wr.playback_tracking;
    }
    if resolved.title.is_empty() {
        resolved.title = wr.title;
    }
    if resolved.artist.is_empty() {
        resolved.artist = wr.artist;
    }
    if resolved.duration_ms == 0 {
        resolved.duration_ms = wr.duration_ms;
    }
    if resolved.thumbnail_url.is_none() {
        resolved.thumbnail_url = wr.thumbnail_url;
    }
    if resolved.loudness_db.is_none() {
        resolved.loudness_db = wr.loudness_db;
    }
}

async fn fetch_or_use_web_remix(
    http: &reqwest::Client,
    video_id: &str,
    cookie: &str,
    cached: Option<ParsedPlayerMetadata>,
    cancel: &AtomicBool,
) -> Option<ParsedPlayerMetadata> {
    if cached.is_some() {
        return cached;
    }
    let profile = CLIENT_PROFILES.iter().find(|p| p.name == "WEB_REMIX")?;
    let InnerTubeFetchResult::Json(json) =
        post_innertube_player(http, profile, video_id, cookie, None, cancel).await
    else {
        return None;
    };
    Some(parse_player_metadata(&json))
}

/// Converts a browser `Cookie` header (`k1=v1; k2=v2`) into Netscape HTTP Cookie File format
/// accepted by `yt-dlp --cookies`.
fn format_netscape_cookies(cookie_header: &str) -> String {
    let mut seen: BTreeMap<&str, &str> = BTreeMap::new();

    for part in cookie_header.split(';') {
        let trimmed = part.trim();
        let Some((name, value)) = trimmed.split_once('=') else {
            continue;
        };
        let name = name.trim();
        let value = value.trim();
        if name.is_empty() || value.is_empty() {
            continue;
        }
        // Sanitize tabs/newlines so the Netscape TSV file cannot be corrupted.
        if name.contains(['\t', '\r', '\n']) || value.contains(['\t', '\r', '\n']) {
            continue;
        }
        seen.insert(name, value);
    }

    let mut out = String::with_capacity(32 + cookie_header.len() + seen.len() * 40);
    out.push_str("# Netscape HTTP Cookie File\n");
    const EXPIRY: &str = "2147483647";

    for (name, value) in seen {
        let _ = writeln!(out, ".youtube.com\tTRUE\t/\tTRUE\t{EXPIRY}\t{name}\t{value}");
    }
    out
}

/// Removes orphaned `melodesk-cookies-*.txt` files left behind by previously aborted or killed
/// processes (skipping files owned by the current PID).
fn sweep_stale_cookie_files(dir: &Path) {
    let my_prefix = format!("melodesk-cookies-{}-", std::process::id());
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with("melodesk-cookies-")
            && name_str.ends_with(".txt")
            && !name_str.starts_with(&my_prefix)
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// RAII temporary cookie file guard in app-private `%LOCALAPPDATA%\MeloDesk` that creates
/// exclusively with `create_new(true)` and unconditionally deletes the file on drop.
struct TempCookieFile {
    path: PathBuf,
}

impl TempCookieFile {
    fn write_from_header(cookie_header: &str) -> std::io::Result<Self> {
        let dir = app_local_data_dir().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "app-private local data directory unavailable",
            )
        })?;
        std::fs::create_dir_all(&dir)?;

        static SWEPT: OnceLock<()> = OnceLock::new();
        SWEPT.get_or_init(|| sweep_stale_cookie_files(&dir));

        let mut content = format_netscape_cookies(cookie_header);
        let pid = std::process::id();
        let seq = TEMP_COOKIE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let mut nonce = [0u8; 8];
        rand::thread_rng().fill_bytes(&mut nonce);
        let filename = format!(
            "melodesk-cookies-{pid}-{ts}-{seq}-{}.txt",
            hex::encode(nonce)
        );
        let path = dir.join(filename);
        let write_res = (|| -> std::io::Result<()> {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)?;
            file.write_all(content.as_bytes())?;
            file.flush()?;
            Ok(())
        })();
        // SAFETY: zeroing valid ASCII UTF-8 bytes to NUL preserves UTF-8 validity before drop.
        unsafe { zeroize_bytes(content.as_bytes_mut()) };
        if let Err(err) = write_res {
            let _ = std::fs::remove_file(&path);
            return Err(err);
        }
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempCookieFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(windows)]
fn scan_python_scripts_for(base_dir: &Path, exe_name: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(base_dir).ok()?;
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.to_ascii_lowercase().starts_with("python"))
        })
        .collect();
    // Prefer newest Python version first (e.g. Python314 over Python311).
    dirs.sort();
    dirs.reverse();
    for dir in dirs {
        let candidate = dir.join("Scripts").join(exe_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn find_in_path(exe_name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        if !dir.is_absolute() {
            continue;
        }
        let candidate = dir.join(exe_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

static YT_DLP_PATH_CACHE: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
static NODE_PATH_CACHE: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

fn resolve_yt_dlp_binary_uncached() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(found) = find_in_path("yt-dlp.exe") {
            return Some(found);
        }
        if let Some(appdata) = std::env::var_os("APPDATA") {
            let py_root = PathBuf::from(&appdata).join("Python");
            if let Some(found) = scan_python_scripts_for(&py_root, "yt-dlp.exe") {
                return Some(found);
            }
        }
        if let Some(local_appdata) = std::env::var_os("LOCALAPPDATA") {
            let py_root = PathBuf::from(&local_appdata).join("Programs").join("Python");
            if let Some(found) = scan_python_scripts_for(&py_root, "yt-dlp.exe") {
                return Some(found);
            }
            let winget = PathBuf::from(&local_appdata)
                .join("Microsoft")
                .join("WinGet")
                .join("Links")
                .join("yt-dlp.exe");
            if winget.is_file() {
                return Some(winget);
            }
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            let scoop = PathBuf::from(profile)
                .join("scoop")
                .join("shims")
                .join("yt-dlp.exe");
            if scoop.is_file() {
                return Some(scoop);
            }
        }
        if let Some(program_data) = std::env::var_os("ProgramData") {
            let choco = PathBuf::from(program_data)
                .join("chocolatey")
                .join("bin")
                .join("yt-dlp.exe");
            if choco.is_file() {
                return Some(choco);
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        find_in_path("yt-dlp")
    }
}

fn find_yt_dlp_binary() -> Option<PathBuf> {
    let cache = YT_DLP_PATH_CACHE.get_or_init(|| Mutex::new(None));
    if let Some(cached) = lock_unpoison(cache).as_ref() {
        if cached.is_absolute() && cached.is_file() {
            return Some(cached.clone());
        }
    }
    let found = resolve_yt_dlp_binary_uncached().filter(|p| p.is_absolute() && p.is_file());
    if let Some(ref p) = found {
        *lock_unpoison(cache) = Some(p.clone());
    }
    found
}

fn resolve_node_binary_uncached() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(found) = find_in_path("node.exe") {
            return Some(found);
        }
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            let default = PathBuf::from(pf).join("nodejs").join("node.exe");
            if default.is_file() {
                return Some(default);
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        find_in_path("node")
    }
}

fn find_node_binary() -> Option<PathBuf> {
    let cache = NODE_PATH_CACHE.get_or_init(|| Mutex::new(None));
    if let Some(cached) = lock_unpoison(cache).as_ref() {
        if cached.is_file() {
            return Some(cached.clone());
        }
    }
    let found = resolve_node_binary_uncached();
    if let Some(ref p) = found {
        *lock_unpoison(cache) = Some(p.clone());
    }
    found
}

async fn run_yt_dlp_json(
    binary: &Path,
    watch_url: &str,
    cookie_file: Option<&Path>,
    extractor_args: Option<&str>,
    js_runtime: Option<&str>,
    quality: AudioQuality,
    cancel: &AtomicBool,
) -> Result<Value, ResolveError> {
    check_cancelled(cancel)?;

    let mut std_cmd = std::process::Command::new(binary);
    std_cmd
        .arg("-f")
        .arg(yt_dlp_format_selector(quality))
        .arg("-J")
        .arg("--no-playlist")
        .arg("--no-warnings");

    if let Some(args) = extractor_args {
        std_cmd.arg("--extractor-args").arg(args);
    }
    if let Some(js) = js_runtime {
        std_cmd.arg("--js-runtimes").arg(js);
    }
    if let Some(cookie_path) = cookie_file {
        std_cmd.arg("--cookies").arg(cookie_path);
    }
    std_cmd.arg("--").arg(watch_url);
    std_cmd.stdout(std::process::Stdio::piped());
    std_cmd.stderr(std::process::Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std_cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut cmd = tokio::process::Command::from(std_cmd);
    cmd.kill_on_drop(true);

    let child = cmd.spawn().map_err(|err| {
        log::warn!("Failed to spawn yt-dlp at {}: {err}", binary.display());
        ResolveError::Unavailable(ERR_UNAVAILABLE.to_string())
    })?;

    let output_fut = child.wait_with_output();
    tokio::pin!(output_fut);

    let timeout = tokio::time::sleep(Duration::from_secs(25));
    tokio::pin!(timeout);

    let poll_period = Duration::from_millis(50);
    let mut cancel_poll =
        tokio::time::interval_at(tokio::time::Instant::now() + poll_period, poll_period);
    cancel_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let output = loop {
        tokio::select! {
            biased;
            res = &mut output_fut => {
                break res.map_err(|e| ResolveError::Unavailable(e.to_string()))?;
            }
            _ = &mut timeout => {
                return Err(ResolveError::Offline(ERR_OFFLINE.to_string()));
            }
            _ = cancel_poll.tick() => {
                if cancel.load(Ordering::Relaxed) {
                    return Err(ResolveError::Cancelled);
                }
            }
        }
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        log::debug!("yt-dlp exited with {}: {}", output.status, stderr.trim());
        return Err(ResolveError::Unavailable(ERR_UNAVAILABLE.to_string()));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let json_line = stdout
        .lines()
        .find(|line| line.trim_start().starts_with('{'))
        .ok_or_else(|| ResolveError::Unavailable(ERR_UNAVAILABLE.to_string()))?;

    serde_json::from_str(json_line)
        .map_err(|_| ResolveError::Unavailable(ERR_UNAVAILABLE.to_string()))
}

async fn resolve_via_yt_dlp(
    http: &reqwest::Client,
    video_id: &str,
    cookie: &str,
    quality: AudioQuality,
    cancel: &AtomicBool,
) -> Result<ResolvedAudio, ResolveError> {
    check_cancelled(cancel)?;
    if !is_video_id(video_id) {
        return Err(ResolveError::Unavailable(ERR_UNAVAILABLE.to_string()));
    }
    let Some(binary) = find_yt_dlp_binary() else {
        log::debug!("yt-dlp executable not installed; skipping yt-dlp fallback");
        return Err(ResolveError::Unavailable(ERR_UNAVAILABLE.to_string()));
    };
    let js_runtime = find_node_binary().map(|p| format!("node:{}", p.display()));

    // Stage 1: Unauthenticated `android` client alone (must NOT be combined with `android_vr` in
    // one yt-dlp call, otherwise `android_vr`'s 403-gated itag 18 overwrites `android`'s working itag 18).
    let yt_url = format!("{YOUTUBE_ORIGIN}/watch?v={video_id}");
    for extractor_args in [
        "youtube:player_client=android",
        "youtube:player_client=android_vr",
    ] {
        check_cancelled(cancel)?;
        if let Ok(info) = run_yt_dlp_json(
            &binary,
            &yt_url,
            None,
            Some(extractor_args),
            js_runtime.as_deref(),
            quality,
            cancel,
        )
        .await
        {
            if let Some(resolved) =
                select_probed_yt_dlp_candidate(http, video_id, &info, quality, cancel).await?
            {
                return Ok(resolved);
            }
        }
    }

    check_cancelled(cancel)?;

    // Stage 2: Cookie-authenticated fallback (for age-restricted / private tracks).
    if !cookie.is_empty() {
        let cookie_file = TempCookieFile::write_from_header(cookie)
            .map_err(|e| ResolveError::Unavailable(format!("cookie temp write failed: {e}")))?;
        let music_url = format!("{MUSIC_ORIGIN}/watch?v={video_id}");
        let res = run_yt_dlp_json(
            &binary,
            &music_url,
            Some(cookie_file.path()),
            None,
            js_runtime.as_deref(),
            quality,
            cancel,
        )
        .await;
        drop(cookie_file);

        let info = res?;
        if let Some(resolved) =
            select_probed_yt_dlp_candidate(http, video_id, &info, quality, cancel).await?
        {
            return Ok(resolved);
        }
    }

    Err(ResolveError::Unavailable(ERR_UNAVAILABLE.to_string()))
}

async fn select_probed_yt_dlp_candidate(
    http: &reqwest::Client,
    video_id: &str,
    info: &Value,
    quality: AudioQuality,
    cancel: &AtomicBool,
) -> Result<Option<ResolvedAudio>, ResolveError> {
    let entries = extract_yt_dlp_candidates(info);
    if entries.is_empty() {
        return Ok(None);
    }

    let mut scored: Vec<((u32, u64), usize)> = entries
        .iter()
        .enumerate()
        .filter_map(|(idx, (c, _))| format_priority_score(c, quality).map(|score| (score, idx)))
        .collect();
    scored.sort_by(|(a, _), (b, _)| b.cmp(a));
    let mut seen_urls = HashSet::with_capacity(scored.len());

    for (_, idx) in scored {
        let (best, raw_headers) = &entries[idx];
        if !seen_urls.insert(best.url.as_str()) {
            continue;
        }
        check_cancelled(cancel)?;
        let mut headers = raw_headers.clone();
        if !headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("user-agent"))
        {
            headers.push(("User-Agent".to_string(), DESKTOP_USER_AGENT.to_string()));
        }
        if let Some(probed) =
            probe_stream_url(http, &best.url, &headers, best.content_length, cancel).await?
        {
            log::info!(
                "Resolved {video_id} via yt-dlp quality={quality:?} itag={:?} len={:?}",
                best.itag,
                probed.content_length.or(best.content_length)
            );
            return Ok(Some(build_yt_dlp_resolved(
                video_id,
                info,
                best,
                headers,
                probed,
            )));
        }
        log::debug!(
            "yt-dlp candidate itag={:?} for {video_id} failed multi-range probe; trying next",
            best.itag
        );
    }

    Ok(None)
}

fn is_direct_https_protocol(protocol: Option<&str>) -> bool {
    match protocol {
        None => true,
        Some(p) => p.is_empty() || p.eq_ignore_ascii_case("https"),
    }
}

fn candidate_from_yt_dlp_item(
    item: &Value,
    fallback_headers: &[(String, String)],
) -> Option<(CandidateFormat, Vec<(String, String)>)> {
    let url = item["url"]
        .as_str()
        .filter(|s| !s.is_empty() && is_allowed_stream_url(s))?;
    let protocol = item["protocol"].as_str();
    if !is_direct_https_protocol(protocol) {
        return None;
    }
    let acodec = item["acodec"].as_str().map(ToString::to_string);
    if acodec.as_deref().is_some_and(|c| c.eq_ignore_ascii_case("none")) {
        return None;
    }
    let vcodec = item["vcodec"].as_str();
    let itag = item["format_id"].as_str().and_then(|s| s.parse::<u32>().ok());
    let ext = item["ext"].as_str();
    let mime = mime_from_ext_and_codec(ext, acodec.as_deref(), vcodec);
    if !is_symphonia_decodable_audio(itag, &mime, acodec.as_deref()) {
        return None;
    }

    let bitrate = item["abr"]
        .as_f64()
        .or_else(|| item["tbr"].as_f64())
        .map(|kbps| (kbps * 1000.0) as u64)
        .unwrap_or(0);
    // Only trust exact `filesize`; `filesize_approx` is a bitrate estimate that can exceed the real
    // byte length and trigger HTTP 416 on tail range probes. Exact length is discovered by probing.
    let size = item["filesize"].as_u64();
    let mut headers = parse_http_headers(&item["http_headers"]);
    if headers.is_empty() {
        headers = fallback_headers.to_vec();
    }

    Some((
        CandidateFormat {
            itag,
            url: url.to_string(),
            signature_cipher: None,
            mime_type: mime,
            audio_codec: acodec,
            bitrate,
            content_length: size,
            approx_duration_ms: None,
        },
        headers,
    ))
}

fn extract_yt_dlp_candidates(info: &Value) -> Vec<(CandidateFormat, Vec<(String, String)>)> {
    let top_headers = parse_http_headers(&info["http_headers"]);
    let mut out = Vec::new();

    if let Some(formats_arr) = info["formats"].as_array() {
        for item in formats_arr {
            if let Some(entry) = candidate_from_yt_dlp_item(item, &top_headers) {
                out.push(entry);
            }
        }
    }
    if let Some(req_fmts) = info["requested_formats"].as_array() {
        for item in req_fmts {
            if let Some(entry) = candidate_from_yt_dlp_item(item, &top_headers) {
                out.push(entry);
            }
        }
    }
    if let Some(entry) = candidate_from_yt_dlp_item(info, &top_headers) {
        out.push(entry);
    }

    out
}

fn build_yt_dlp_resolved(
    video_id: &str,
    info: &Value,
    best: &CandidateFormat,
    headers: Vec<(String, String)>,
    probed: ProbedStream,
) -> ResolvedAudio {
    let title = info["track"]
        .as_str()
        .or_else(|| info["title"].as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    let artist = info["artist"]
        .as_str()
        .or_else(|| info["creator"].as_str())
        .or_else(|| info["uploader"].as_str())
        .or_else(|| info["channel"].as_str())
        .unwrap_or("")
        .trim()
        .trim_end_matches(" - Topic")
        .to_string();

    let duration_ms = info["duration"]
        .as_f64()
        .filter(|d| d.is_finite() && *d > 0.0)
        .map(|d| (d * 1000.0).round() as u64)
        .unwrap_or(0);

    let thumbnail_url = info["thumbnail"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let loudness_db = info["loudness"]
        .as_f64()
        .filter(|v| v.is_finite())
        .map(|v| v as f32);

    ResolvedAudio {
        video_id: video_id.to_string(),
        url: best.url.clone(),
        headers,
        title,
        artist,
        duration_ms,
        thumbnail_url,
        itag: best.itag,
        bitrate: best.bitrate,
        mime_type: Some(best.mime_type.clone()),
        content_length: probed.content_length.or(best.content_length),
        initial_chunk: probed.initial_chunk,
        loudness_db,
        playback_tracking: None,
        source: ResolveSource::YtDlp,
    }
}

fn mime_from_ext_and_codec(
    ext: Option<&str>,
    acodec: Option<&str>,
    vcodec: Option<&str>,
) -> String {
    let ext = ext.unwrap_or("");
    let acodec = acodec.unwrap_or("");
    let has_video = vcodec.is_some_and(|v| !v.is_empty() && !v.eq_ignore_ascii_case("none"));
    if contains_ascii_ignore_case(acodec, "opus") {
        return "audio/webm; codecs=\"opus\"".to_string();
    }
    let no_acodec = acodec.is_empty() || acodec.eq_ignore_ascii_case("none");
    if ext.eq_ignore_ascii_case("m4a") {
        if no_acodec {
            "audio/mp4; codecs=\"mp4a.40.2\"".to_string()
        } else {
            format!("audio/mp4; codecs=\"{}\"", acodec.to_ascii_lowercase())
        }
    } else if ext.eq_ignore_ascii_case("mp4") {
        let prefix = if has_video { "video/mp4" } else { "audio/mp4" };
        if no_acodec {
            format!("{prefix}; codecs=\"mp4a.40.2\"")
        } else {
            format!("{prefix}; codecs=\"{}\"", acodec.to_ascii_lowercase())
        }
    } else if ext.eq_ignore_ascii_case("mp3") {
        "audio/mpeg".to_string()
    } else if ext.eq_ignore_ascii_case("ogg") {
        "audio/ogg; codecs=\"vorbis\"".to_string()
    } else if ext.eq_ignore_ascii_case("webm") {
        if no_acodec {
            "audio/webm".to_string()
        } else {
            format!("audio/webm; codecs=\"{}\"", acodec.to_ascii_lowercase())
        }
    } else if ext.eq_ignore_ascii_case("flac") {
        "audio/flac".to_string()
    } else if ext.eq_ignore_ascii_case("wav") {
        "audio/wav".to_string()
    } else if starts_with_ascii_ignore_case(acodec, "mp4a")
        || contains_ascii_ignore_case(acodec, "aac")
    {
        let prefix = if has_video { "video/mp4" } else { "audio/mp4" };
        format!("{prefix}; codecs=\"{}\"", acodec.to_ascii_lowercase())
    } else if !acodec.is_empty() {
        format!("audio/unknown; codecs=\"{}\"", acodec.to_ascii_lowercase())
    } else {
        "audio/mp4".to_string()
    }
}

fn parse_http_headers(val: &Value) -> Vec<(String, String)> {
    let Some(map) = val.as_object() else {
        return Vec::new();
    };
    map.iter()
        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_fmt(itag: Option<u32>, mime: &str, codec: Option<&str>, bitrate: u64) -> CandidateFormat {
        CandidateFormat {
            itag,
            url: format!("https://example.googlevideo.com/videoplayback?itag={}", itag.unwrap_or(0)),
            signature_cipher: None,
            mime_type: mime.to_string(),
            audio_codec: codec.map(ToString::to_string),
            bitrate,
            content_length: Some(3_000_000),
            approx_duration_ms: Some(180_000),
        }
    }

    #[test]
    fn format_selection_ranks_256k_premium_774_141_over_251_140_250_249_139_18() {
        let opus_774 = mk_fmt(Some(774), "audio/webm; codecs=\"opus\"", Some("opus"), 264_000);
        let aac_141 = mk_fmt(Some(141), "audio/mp4; codecs=\"mp4a.40.2\"", Some("mp4a.40.2"), 258_000);
        let opus_251 = mk_fmt(Some(251), "audio/webm; codecs=\"opus\"", Some("opus"), 160_000);
        let aac_140 = mk_fmt(Some(140), "audio/mp4; codecs=\"mp4a.40.2\"", Some("mp4a.40.2"), 128_000);
        let opus_250 = mk_fmt(Some(250), "audio/webm; codecs=\"opus\"", Some("opus"), 70_000);
        let opus_249 = mk_fmt(Some(249), "audio/webm; codecs=\"opus\"", Some("opus"), 50_000);
        let aac_139 = mk_fmt(Some(139), "audio/mp4; codecs=\"mp4a.40.5\"", Some("mp4a.40.5"), 48_000);
        let muxed_18 = mk_fmt(Some(18), "video/mp4; codecs=\"avc1.42001E, mp4a.40.2\"", Some("mp4a.40.2"), 500_000);

        let all = vec![
            muxed_18.clone(),
            aac_139.clone(),
            opus_249.clone(),
            opus_250.clone(),
            aac_140.clone(),
            opus_251.clone(),
            aac_141.clone(),
            opus_774.clone(),
        ];
        let ranked_itags: Vec<Option<u32>> = rank_formats(&all, AudioQuality::High)
            .into_iter()
            .map(|f| f.itag)
            .collect();
        assert_eq!(
            ranked_itags,
            vec![
                Some(774),
                Some(141),
                Some(251),
                Some(140),
                Some(250),
                Some(249),
                Some(139),
                Some(18),
            ]
        );

        // When 141 has higher bitrate than 774, both share Tier 100 so highest bitrate wins.
        let opus_774_lower = mk_fmt(Some(774), "audio/webm; codecs=\"opus\"", Some("opus"), 252_000);
        let higher_141 = vec![opus_774_lower, aac_141.clone()];
        assert_eq!(
            select_best_format(&higher_141, AudioQuality::High).and_then(|f| f.itag),
            Some(141)
        );

        // Without 256k Premium formats, 251 (Opus ~160k) beats 140 (AAC 128k).
        let no_premium = vec![muxed_18.clone(), aac_140.clone(), opus_251.clone()];
        assert_eq!(
            select_best_format(&no_premium, AudioQuality::High).and_then(|f| f.itag),
            Some(251)
        );

        // Opus alone is now natively decodable by NativeOpusDecoder.
        assert_eq!(
            select_best_format(&[opus_251], AudioQuality::High).and_then(|f| f.itag),
            Some(251)
        );
    }

    #[test]
    fn format_selection_for_normal_and_low_tiers_respects_bandwidth_targets() {
        let opus_774 = mk_fmt(Some(774), "audio/webm; codecs=\"opus\"", Some("opus"), 264_000);
        let aac_141 = mk_fmt(Some(141), "audio/mp4; codecs=\"mp4a.40.2\"", Some("mp4a.40.2"), 258_000);
        let opus_251 = mk_fmt(Some(251), "audio/webm; codecs=\"opus\"", Some("opus"), 160_000);
        let aac_140 = mk_fmt(Some(140), "audio/mp4; codecs=\"mp4a.40.2\"", Some("mp4a.40.2"), 128_000);
        let opus_250 = mk_fmt(Some(250), "audio/webm; codecs=\"opus\"", Some("opus"), 70_000);
        let opus_249 = mk_fmt(Some(249), "audio/webm; codecs=\"opus\"", Some("opus"), 50_000);
        let aac_139 = mk_fmt(Some(139), "audio/mp4; codecs=\"mp4a.40.5\"", Some("mp4a.40.5"), 48_000);
        let muxed_18 = mk_fmt(Some(18), "video/mp4; codecs=\"avc1.42001E, mp4a.40.2\"", Some("mp4a.40.2"), 500_000);

        let all = vec![
            muxed_18, aac_139, opus_249, opus_250, aac_140, opus_251, aac_141, opus_774,
        ];

        // Normal: 251 > 140 > 250 > 249 > 139, with 774/141 ranked strictly below normal audio-only.
        let normal_itags: Vec<Option<u32>> = rank_formats(&all, AudioQuality::Normal)
            .into_iter()
            .map(|f| f.itag)
            .collect();
        assert_eq!(
            normal_itags,
            vec![
                Some(251),
                Some(140),
                Some(250),
                Some(249),
                Some(139),
                Some(774),
                Some(141),
                Some(18),
            ]
        );
        assert_eq!(
            select_best_format(&all, AudioQuality::Normal).and_then(|f| f.itag),
            Some(251)
        );

        // Low: 249 (~50k Opus) > 139 (48k AAC) > 250 (~70k Opus) > 140 > 251 > 774/141 > 18.
        let low_itags: Vec<Option<u32>> = rank_formats(&all, AudioQuality::Low)
            .into_iter()
            .map(|f| f.itag)
            .collect();
        assert_eq!(
            low_itags,
            vec![
                Some(249),
                Some(139),
                Some(250),
                Some(140),
                Some(251),
                Some(141),
                Some(774),
                Some(18),
            ]
        );
        assert_eq!(
            select_best_format(&all, AudioQuality::Low).and_then(|f| f.itag),
            Some(249)
        );

        // Verify yt-dlp format selectors lead with the matching tier itags.
        assert!(yt_dlp_format_selector(AudioQuality::High).starts_with("774/141/251/140"));
        assert!(yt_dlp_format_selector(AudioQuality::Normal).starts_with("251/140/250/249/139"));
        assert!(yt_dlp_format_selector(AudioQuality::Low).starts_with("249/139/250/140"));
    }

    #[test]
    fn parses_signature_cipher_and_ranks_ciphered_774_and_141() {
        let sample = json!({
            "streamingData": {
                "adaptiveFormats": [
                    {
                        "itag": 141,
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                        "averageBitrate": 257611,
                        "contentLength": "6989429",
                        "signatureCipher": "s=enc_sig_141&sp=sig&url=https%3A%2F%2Frr1.googlevideo.com%2Fvideoplayback%3Fitag%3D141"
                    },
                    {
                        "itag": 774,
                        "mimeType": "audio/webm; codecs=\"opus\"",
                        "averageBitrate": 264632,
                        "contentLength": "7180185",
                        "signatureCipher": "s=enc_sig_774&sp=sig&url=https%3A%2F%2Frr1.googlevideo.com%2Fvideoplayback%3Fitag%3D774"
                    }
                ]
            }
        });
        assert!(extract_candidate_formats(&sample, false).is_empty());
        let cands = extract_candidate_formats(&sample, true);
        let ranked = rank_formats(&cands, AudioQuality::High);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].itag, Some(774));
        assert_eq!(ranked[0].signature_cipher.as_ref().unwrap().sig, "enc_sig_774");
        assert_eq!(ranked[1].itag, Some(141));
        assert_eq!(ranked[1].signature_cipher.as_ref().unwrap().sp, "sig");
    }

    #[test]
    fn formats_netscape_cookies_correctly() {
        let cookie_header = "SAPISID=abc/123; SID=xyz999; INVALID_NO_EQ; PREF=tz=Asia.Seoul";
        let netscape = format_netscape_cookies(cookie_header);
        assert!(netscape.starts_with("# Netscape HTTP Cookie File\n"));
        assert!(netscape.contains(".youtube.com\tTRUE\t/\tTRUE\t2147483647\tSAPISID\tabc/123\n"));
        assert!(netscape.contains(".youtube.com\tTRUE\t/\tTRUE\t2147483647\tSID\txyz999\n"));
        assert!(netscape.contains(".youtube.com\tTRUE\t/\tTRUE\t2147483647\tPREF\ttz=Asia.Seoul\n"));
        assert!(!netscape.contains("INVALID_NO_EQ"));
    }

    #[test]
    fn builds_multi_scheme_sapisid_authorization_header() {
        let cookie = "SAPISID=aaa; __Secure-1PAPISID=bbb; __Secure-3PAPISID=ccc";
        let auth = build_authorization_header_at(cookie, "aaa", MUSIC_ORIGIN, 1_700_000_000);
        assert!(auth.contains("SAPISIDHASH 1700000000_"));
        assert!(auth.contains("SAPISID1PHASH 1700000000_"));
        assert!(auth.contains("SAPISID3PHASH 1700000000_"));
    }

    #[test]
    fn mobile_client_profiles_do_not_send_web_auth_headers() {
        assert!(CLIENT_PROFILES
            .iter()
            .any(|p| p.client_name == "ANDROID" && !p.send_auth && p.needs_visitor_data));
        for profile in CLIENT_PROFILES {
            if matches!(profile.client_name, "ANDROID" | "ANDROID_VR" | "IOS") {
                assert!(
                    !profile.send_auth,
                    "mobile profile {} must not send web SAPISIDHASH/Cookie auth (causes HTTP 400)",
                    profile.name
                );
            }
        }
    }

    #[test]
    fn rank_formats_orders_all_decodable_candidates_and_deduplicates_urls() {
        let opus_251 = mk_fmt(Some(251), "audio/webm; codecs=\"opus\"", Some("opus"), 160_000);
        let aac_139 = mk_fmt(Some(139), "audio/mp4; codecs=\"mp4a.40.5\"", Some("mp4a.40.5"), 48_000);
        let aac_140 = mk_fmt(Some(140), "audio/mp4; codecs=\"mp4a.40.2\"", Some("mp4a.40.2"), 128_000);
        let aac_140_dup = aac_140.clone();
        let muxed_18 = mk_fmt(Some(18), "video/mp4; codecs=\"avc1.42001E, mp4a.40.2\"", Some("mp4a.40.2"), 500_000);

        let all = vec![opus_251, muxed_18, aac_139, aac_140, aac_140_dup];
        let ranked_itags: Vec<Option<u32>> = rank_formats(&all, AudioQuality::High)
            .into_iter()
            .map(|f| f.itag)
            .collect();
        assert_eq!(ranked_itags, vec![Some(251), Some(140), Some(139), Some(18)]);
    }

    #[test]
    fn signed_in_session_cookie_detector_skips_synthetic_sapisid_only_cookies() {
        assert!(!has_signed_in_session_cookies("SAPISID=live_integration_check"));
        assert!(!has_signed_in_session_cookies("SID=abc123"));
        assert!(has_signed_in_session_cookies("SAPISID=abc/123; SID=xyz999"));
        assert!(has_signed_in_session_cookies(
            "SAPISID=abc/123; __Secure-3PSID=xyz999"
        ));
    }

    #[test]
    fn secondary_probe_ranges_cover_mid_and_tail_for_large_streams() {
        assert_eq!(
            secondary_probe_ranges(4_000_000),
            vec![(2_000_000, 2_000_001), (3_800_000, 3_800_001)]
        );
        assert_eq!(secondary_probe_ranges(100), vec![(98, 99)]);
        assert!(secondary_probe_ranges(2).is_empty());
    }

    #[test]
    fn extract_yt_dlp_candidates_skips_hls_and_video_only_while_keeping_opus() {
        let sample = json!({
            "formats": [
                {
                    "format_id": "234",
                    "ext": "mp4",
                    "acodec": "mp4a.40.2",
                    "vcodec": "none",
                    "protocol": "m3u8_native",
                    "url": "https://manifest.googlevideo.com/api/manifest/hls_playlist/1.m3u8"
                },
                {
                    "format_id": "251",
                    "ext": "webm",
                    "acodec": "opus",
                    "vcodec": "none",
                    "protocol": "https",
                    "abr": 160.0,
                    "url": "https://example.googlevideo.com/videoplayback?itag=251"
                },
                {
                    "format_id": "137",
                    "ext": "mp4",
                    "acodec": "none",
                    "vcodec": "avc1.640028",
                    "protocol": "https",
                    "url": "https://example.googlevideo.com/videoplayback?itag=137"
                },
                {
                    "format_id": "18",
                    "ext": "mp4",
                    "acodec": "mp4a.40.2",
                    "vcodec": "avc1.42001E",
                    "protocol": "https",
                    "tbr": 444.0,
                    "url": "https://example.googlevideo.com/videoplayback?itag=18"
                },
                {
                    "format_id": "140",
                    "ext": "m4a",
                    "acodec": "mp4a.40.2",
                    "vcodec": "none",
                    "protocol": "https",
                    "abr": 129.0,
                    "url": "https://example.googlevideo.com/videoplayback?itag=140"
                }
            ]
        });

        let entries = extract_yt_dlp_candidates(&sample);
        let cands: Vec<CandidateFormat> = entries.into_iter().map(|(c, _)| c).collect();
        let ranked = rank_formats(&cands, AudioQuality::High);
        assert_eq!(ranked.len(), 3);
        assert_eq!(ranked[0].itag, Some(251));
        assert!(ranked[0].mime_type.starts_with("audio/webm"));
        assert_eq!(ranked[1].itag, Some(140));
        assert!(ranked[1].mime_type.starts_with("audio/mp4"));
        assert_eq!(ranked[2].itag, Some(18));
        assert!(ranked[2].mime_type.starts_with("video/mp4"));
    }

    #[test]
    fn probe_stream_url_prewarms_chunk0_concurrently_and_rejects_gated_mid_range() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;

        let total_size = CHUNK_SIZE * 3 + 512;
        let payload: Arc<Vec<u8>> = Arc::new((0..total_size).map(|i| (i % 251) as u8).collect());
        let gate_mid = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();

        let payload_srv = Arc::clone(&payload);
        let gate_srv = Arc::clone(&gate_mid);
        let stop_srv = Arc::clone(&stop);
        let srv = std::thread::spawn(move || {
            while !stop_srv.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let data = Arc::clone(&payload_srv);
                        let gate = Arc::clone(&gate_srv);
                        std::thread::spawn(move || {
                            let mut req_buf = [0u8; 2048];
                            let n = stream.read(&mut req_buf).unwrap_or(0);
                            let req_str = String::from_utf8_lossy(&req_buf[..n]);
                            let mut start = 0usize;
                            let mut end = data.len() - 1;
                            for line in req_str.lines() {
                                if let Some(val) = line
                                    .strip_prefix("range: bytes=")
                                    .or_else(|| line.strip_prefix("Range: bytes="))
                                {
                                    if let Some((s, e)) = val.trim().split_once('-') {
                                        start = s.parse().unwrap_or(0);
                                        end = e.parse().unwrap_or(data.len() - 1).min(data.len() - 1);
                                    }
                                }
                            }
                            if gate.load(Ordering::Relaxed) && start > 0 {
                                let _ = stream.write_all(
                                    b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                );
                                let _ = stream.flush();
                                return;
                            }
                            let slice = &data[start..=end];
                            let header = format!(
                                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                data.len(),
                                slice.len()
                            );
                            let _ = stream.write_all(header.as_bytes());
                            let _ = stream.write_all(slice);
                            let _ = stream.flush();
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let cancel = AtomicBool::new(false);
        let url = format!("http://{addr}/stream");

        // 1. Happy path: concurrent probe verifies Chunk 0 + mid + tail AND returns full Chunk 0.
        let probed = rt
            .block_on(probe_stream_url_unchecked(
                &http,
                &url,
                &[],
                Some(total_size as u64),
                &cancel,
            ))
            .expect("probe must not cancel")
            .expect("probe must succeed");
        assert_eq!(probed.content_length, Some(total_size as u64));
        let chunk0 = probed.initial_chunk.expect("Chunk 0 must be pre-warmed");
        assert_eq!(chunk0.as_slice(), &payload[..CHUNK_SIZE]);

        // 2. PO-token gated mid/tail returns HTTP 403 -> probe rejects cleanly.
        gate_mid.store(true, Ordering::Relaxed);
        let gated = rt
            .block_on(probe_stream_url_unchecked(
                &http,
                &url,
                &[],
                Some(total_size as u64),
                &cancel,
            ))
            .expect("probe must not cancel");
        assert!(gated.is_none(), "mid/tail 403 must reject candidate");

        // 3. Cancellation returns Err(ResolveError::Cancelled) immediately.
        cancel.store(true, Ordering::Relaxed);
        let cancelled = rt.block_on(probe_stream_url_unchecked(
            &http,
            &url,
            &[],
            Some(total_size as u64),
            &cancel,
        ));
        assert!(matches!(cancelled, Err(ResolveError::Cancelled)));

        stop.store(true, Ordering::Relaxed);
        let _ = srv.join();
    }

    #[test]
    fn stream_url_allowlist_and_yt_dlp_protocol_reject_http_userinfo_and_non_googlevideo() {
        assert!(is_allowed_stream_url(
            "https://rr1---sn-n4v7sn7l.googlevideo.com/videoplayback?itag=251"
        ));
        assert!(is_allowed_stream_url(
            "https://r1.sn-abc.c.googlevideo.com:443/videoplayback?itag=774"
        ));

        for bad in [
            "http://rr1.googlevideo.com/videoplayback?itag=251",
            "https://googlevideo.com/videoplayback",
            "https://evilgooglevideo.com/videoplayback",
            "https://rr1.googlevideo.com.evil.com/videoplayback",
            "https://user:pass@rr1.googlevideo.com/videoplayback",
            "https://127.0.0.1/videoplayback",
            "https://[::1]/videoplayback",
            "http://127.0.0.1:8080/stream",
            "https://rr1.googlevideo.com:8443/videoplayback",
            "https://.googlevideo.com/videoplayback",
        ] {
            assert!(!is_allowed_stream_url(bad), "must reject stream URL: {bad}");
        }

        // extract_candidate_formats drops non-googlevideo & http:// candidates (direct and ciphered).
        let sample = json!({
            "streamingData": {
                "adaptiveFormats": [
                    {
                        "itag": 251,
                        "mimeType": "audio/webm; codecs=\"opus\"",
                        "url": "http://rr1.googlevideo.com/videoplayback?itag=251"
                    },
                    {
                        "itag": 140,
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                        "url": "https://127.0.0.1/secret"
                    },
                    {
                        "itag": 774,
                        "mimeType": "audio/webm; codecs=\"opus\"",
                        "signatureCipher": "s=abc&sp=sig&url=https%3A%2F%2Fevil.com%2Fsteal"
                    }
                ]
            }
        });
        assert!(extract_candidate_formats(&sample, true).is_empty());

        // yt-dlp candidate extractor rejects http protocol and non-googlevideo URLs.
        let yt_dlp_bad = json!({
            "formats": [
                {
                    "format_id": "251",
                    "ext": "webm",
                    "acodec": "opus",
                    "vcodec": "none",
                    "protocol": "http",
                    "url": "https://rr1.googlevideo.com/videoplayback?itag=251"
                },
                {
                    "format_id": "140",
                    "ext": "m4a",
                    "acodec": "mp4a.40.2",
                    "vcodec": "none",
                    "protocol": "https",
                    "url": "https://evil.example/videoplayback?itag=140"
                }
            ]
        });
        assert!(extract_yt_dlp_candidates(&yt_dlp_bad).is_empty());

        // probe_stream_url refuses loopback / non-googlevideo URLs without contacting network.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let cancel = AtomicBool::new(false);
        let res = rt
            .block_on(probe_stream_url(
                &http,
                "http://127.0.0.1:9/ssrf",
                &[],
                None,
                &cancel,
            ))
            .unwrap();
        assert!(res.is_none());

        // TempCookieFile writes outside %TEMP% (in app-private dir) and cleans up on drop;
        // stale cookie sweep removes orphaned files from other PIDs only.
        if let Ok(cookie_file) = TempCookieFile::write_from_header("SAPISID=abc; SID=xyz") {
            let p = cookie_file.path().to_path_buf();
            assert!(p.is_file());
            assert_ne!(p.parent(), Some(std::env::temp_dir().as_path()));
            let dir = p.parent().unwrap().to_path_buf();
            let orphan = dir.join("melodesk-cookies-0-1-1-deadbeef.txt");
            let _ = std::fs::write(&orphan, b"# stale");
            sweep_stale_cookie_files(&dir);
            assert!(!orphan.exists(), "stale cookie from other PID must be swept");
            assert!(p.exists(), "active cookie from current PID must remain");
            drop(cookie_file);
            assert!(!p.exists(), "Drop must delete TempCookieFile");
        }
    }
}
