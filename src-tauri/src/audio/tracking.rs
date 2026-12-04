use crate::account::extract_sapisid;
use rand::Rng;
use sha1::{Digest, Sha1};
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use url::Url;

const ORIGIN_MUSIC: &str = "https://music.youtube.com";
const WEB_REMIX_CLIENT_VERSION: &str = "1.20250101.01.00";
const TRACKING_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const WATCHTIME_INTERVAL: Duration = Duration::from_secs(30);
const CPN_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";

#[derive(Debug, Clone, Default)]
pub struct PlaybackTracking {
    pub playback_url: Option<String>,
    pub watchtime_url: Option<String>,
}

impl PlaybackTracking {
    pub fn is_empty(&self) -> bool {
        self.playback_url.is_none() && self.watchtime_url.is_none()
    }
}

fn generate_cpn() -> String {
    let mut rng = rand::thread_rng();
    let raw: [u8; 16] = rng.gen();
    let mut out = String::with_capacity(16);
    for b in raw {
        out.push(CPN_ALPHABET[(b & 63) as usize] as char);
    }
    out
}

#[inline]
fn format_u64_into(mut value: u64, buf: &mut [u8; 24]) -> &str {
    if value == 0 {
        return "0";
    }
    let mut idx = buf.len();
    while value > 0 {
        idx -= 1;
        buf[idx] = b'0' + (value % 10) as u8;
        value /= 10;
    }
    std::str::from_utf8(&buf[idx..]).unwrap_or("0")
}

#[inline]
fn format_seconds_ms_into(ms: u64, buf: &mut [u8; 28]) -> &str {
    let mut secs = ms / 1000;
    let rem = (ms % 1000) as usize;
    let mut idx = buf.len();
    idx -= 1;
    buf[idx] = b'0' + (rem % 10) as u8;
    idx -= 1;
    buf[idx] = b'0' + ((rem / 10) % 10) as u8;
    idx -= 1;
    buf[idx] = b'0' + (rem / 100) as u8;
    idx -= 1;
    buf[idx] = b'.';
    if secs == 0 {
        idx -= 1;
        buf[idx] = b'0';
    } else {
        while secs > 0 {
            idx -= 1;
            buf[idx] = b'0' + (secs % 10) as u8;
            secs /= 10;
        }
    }
    std::str::from_utf8(&buf[idx..]).unwrap_or("0.000")
}

fn build_sapisidhash(sapisid: &str, origin: &str) -> String {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    build_sapisidhash_at(sapisid, origin, ts)
}

pub(crate) fn write_sapisidhash_scheme(
    out: &mut String,
    scheme: &str,
    sapisid: &str,
    origin: &str,
    timestamp_secs: u64,
) {
    let mut ts_buf = [0u8; 24];
    let ts_str = format_u64_into(timestamp_secs, &mut ts_buf);
    let mut hasher = Sha1::new();
    hasher.update(ts_str.as_bytes());
    hasher.update(b" ");
    hasher.update(sapisid.as_bytes());
    hasher.update(b" ");
    hasher.update(origin.as_bytes());
    let digest = hasher.finalize();

    let mut hex_buf = [0u8; 40];
    for (i, &b) in digest.iter().enumerate() {
        hex_buf[i * 2] = HEX_LOWER[(b >> 4) as usize];
        hex_buf[i * 2 + 1] = HEX_LOWER[(b & 0x0f) as usize];
    }
    let hex_str = std::str::from_utf8(&hex_buf).unwrap_or("");
    let _ = write!(out, "{scheme} {ts_str}_{hex_str}");
}

fn build_sapisidhash_at(sapisid: &str, origin: &str, timestamp_secs: u64) -> String {
    let mut out = String::with_capacity(64);
    write_sapisidhash_scheme(&mut out, "SAPISIDHASH", sapisid, origin, timestamp_secs);
    out
}

pub(crate) fn is_allowed_tracking_url(url: &Url) -> bool {
    let Some(host) = crate::audio::normalize_https_domain_host(url) else {
        return false;
    };
    crate::audio::is_same_or_subdomain(&host, "youtube.com")
}

fn normalize_tracking_url(base_url: &str) -> Option<Url> {
    let url = if base_url.starts_with('/') && !base_url.starts_with("//") {
        Url::parse(ORIGIN_MUSIC).ok()?.join(base_url).ok()?
    } else {
        Url::parse(base_url).ok()?
    };
    is_allowed_tracking_url(&url).then_some(url)
}

fn merge_query_params(base_url: &str, overrides: &[(&str, &str)]) -> Option<String> {
    let mut url = normalize_tracking_url(base_url)?;
    let mut existing: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();

    for &(key, value) in overrides {
        if let Some(entry) = existing.iter_mut().find(|(k, _)| k == key) {
            entry.1.clear();
            entry.1.push_str(value);
        } else {
            existing.push((key.to_string(), value.to_string()));
        }
    }

    {
        let mut pairs = url.query_pairs_mut();
        pairs.clear();
        for (k, v) in &existing {
            pairs.append_pair(k, v);
        }
    }

    Some(url.into())
}

fn build_stats_ping_url(
    base_url: &str,
    cpn: &str,
    cmt_ms: u64,
    duration_ms: u64,
    rt_secs: f64,
    state: &str,
    extra: &[(&str, &str)],
) -> Option<String> {
    let mut cmt_buf = [0u8; 28];
    let mut len_buf = [0u8; 28];
    let rt_str = format!("{rt_secs:.3}");

    let mut params: [(&str, &str); 12] = [("", ""); 12];
    let base = [
        ("ver", "2"),
        ("c", "WEB_REMIX"),
        ("cver", WEB_REMIX_CLIENT_VERSION),
        ("cpn", cpn),
        ("cmt", format_seconds_ms_into(cmt_ms, &mut cmt_buf)),
        ("rt", rt_str.as_str()),
        ("state", state),
    ];
    let mut count = base.len();
    params[..count].copy_from_slice(&base);
    let extra_n = extra.len().min(params.len() - count - 1);
    params[count..count + extra_n].copy_from_slice(&extra[..extra_n]);
    count += extra_n;
    if duration_ms > 0 {
        params[count] = ("len", format_seconds_ms_into(duration_ms, &mut len_buf));
        count += 1;
    }
    merge_query_params(base_url, &params[..count])
}

fn build_playback_ping_url(
    base_url: &str,
    cpn: &str,
    cmt_ms: u64,
    duration_ms: u64,
    rt_secs: f64,
    volume: u8,
    muted: bool,
) -> Option<String> {
    let mut vol_buf = [0u8; 24];
    let extra = [
        ("volume", format_u64_into(u64::from(volume.min(100)), &mut vol_buf)),
        ("muted", if muted { "1" } else { "0" }),
    ];
    build_stats_ping_url(base_url, cpn, cmt_ms, duration_ms, rt_secs, "playing", &extra)
}

#[allow(clippy::too_many_arguments)]
fn build_watchtime_ping_url(
    base_url: &str,
    cpn: &str,
    start_ms: u64,
    end_ms: u64,
    cmt_ms: u64,
    duration_ms: u64,
    rt_secs: f64,
    state: &str,
    is_final: bool,
) -> Option<String> {
    let end_ms = end_ms.max(start_ms);
    let mut st_buf = [0u8; 28];
    let mut et_buf = [0u8; 28];
    let extra = [
        ("st", format_seconds_ms_into(start_ms, &mut st_buf)),
        ("et", format_seconds_ms_into(end_ms, &mut et_buf)),
        ("final", if is_final { "1" } else { "0" }),
    ];
    build_stats_ping_url(base_url, cpn, cmt_ms, duration_ms, rt_secs, state, &extra)
}

pub struct PlaybackTracker {
    referer: String,
    tracking: PlaybackTracking,
    cpn: String,
    duration_ms: u64,
    http: reqwest::Client,
    runtime: tokio::runtime::Handle,
    read_cookie: Arc<dyn Fn() -> String + Send + Sync>,
    session_start: Instant,
    playback_reported: bool,
    segment_start_ms: u64,
    last_report: Instant,
}

impl PlaybackTracker {
    pub fn new(
        video_id: String,
        tracking: PlaybackTracking,
        duration_ms: u64,
        http: reqwest::Client,
        runtime: tokio::runtime::Handle,
        read_cookie: Arc<dyn Fn() -> String + Send + Sync>,
    ) -> Self {
        let now = Instant::now();
        let (referer, cpn) = if tracking.is_empty() {
            (String::new(), String::new())
        } else {
            (format!("{ORIGIN_MUSIC}/watch?v={video_id}"), generate_cpn())
        };
        Self {
            referer,
            tracking,
            cpn,
            duration_ms,
            http,
            runtime,
            read_cookie,
            session_start: now,
            playback_reported: false,
            segment_start_ms: 0,
            last_report: now,
        }
    }

    pub fn set_duration_ms(&mut self, duration_ms: u64) {
        if duration_ms > 0 {
            self.duration_ms = duration_ms;
        }
    }

    pub fn on_playback_started(&mut self, pos_ms: u64, volume: u8, muted: bool) {
        if self.playback_reported {
            return;
        }
        self.playback_reported = true;
        self.segment_start_ms = pos_ms;
        self.last_report = Instant::now();

        let Some(base_url) = self.tracking.playback_url.as_deref() else {
            return;
        };
        let rt = self.session_start.elapsed().as_secs_f64();
        if let Some(url) = build_playback_ping_url(
            base_url,
            &self.cpn,
            pos_ms,
            self.duration_ms,
            rt,
            volume,
            muted,
        ) {
            self.fire_get(url);
        }
    }

    pub fn maybe_report_periodic(&mut self, pos_ms: u64) {
        if !self.playback_reported || self.last_report.elapsed() < WATCHTIME_INTERVAL {
            return;
        }
        self.send_watchtime(self.segment_start_ms, pos_ms, pos_ms, "playing", false);
        self.segment_start_ms = pos_ms;
        self.last_report = Instant::now();
    }

    pub fn on_pause(&mut self, pos_ms: u64) {
        if !self.playback_reported {
            return;
        }
        self.send_watchtime(self.segment_start_ms, pos_ms, pos_ms, "paused", false);
        self.segment_start_ms = pos_ms;
        self.last_report = Instant::now();
    }

    pub fn on_resume(&mut self, pos_ms: u64) {
        self.segment_start_ms = pos_ms;
        self.last_report = Instant::now();
    }

    pub fn on_seek(&mut self, old_pos_ms: u64, new_pos_ms: u64, is_playing: bool) {
        if !self.playback_reported {
            self.segment_start_ms = new_pos_ms;
            return;
        }
        if old_pos_ms > self.segment_start_ms {
            let state = if is_playing { "playing" } else { "paused" };
            self.send_watchtime(self.segment_start_ms, old_pos_ms, new_pos_ms, state, false);
        }
        self.segment_start_ms = new_pos_ms;
        self.last_report = Instant::now();
    }

    pub fn on_ended(&mut self, final_pos_ms: u64) {
        if !self.playback_reported {
            return;
        }
        let end_ms = if self.duration_ms > 0 {
            self.duration_ms.max(final_pos_ms)
        } else {
            final_pos_ms
        };
        self.send_watchtime(self.segment_start_ms, end_ms, end_ms, "ended", true);
        self.segment_start_ms = end_ms;
        self.last_report = Instant::now();
    }

    pub fn on_stop(&mut self, pos_ms: u64) {
        if !self.playback_reported {
            return;
        }
        if pos_ms >= self.segment_start_ms {
            self.send_watchtime(self.segment_start_ms, pos_ms, pos_ms, "paused", true);
        }
        self.segment_start_ms = pos_ms;
        self.last_report = Instant::now();
    }

    fn send_watchtime(
        &self,
        start_ms: u64,
        end_ms: u64,
        cmt_ms: u64,
        state: &str,
        is_final: bool,
    ) {
        let Some(base_url) = self.tracking.watchtime_url.as_deref() else {
            return;
        };
        let rt = self.session_start.elapsed().as_secs_f64();
        if let Some(url) = build_watchtime_ping_url(
            base_url,
            &self.cpn,
            start_ms,
            end_ms,
            cmt_ms,
            self.duration_ms,
            rt,
            state,
            is_final,
        ) {
            self.fire_get(url);
        }
    }

    fn fire_get(&self, url: String) {
        let Ok(parsed) = Url::parse(&url) else {
            return;
        };
        if !is_allowed_tracking_url(&parsed) {
            log::warn!("Blocked playback tracking ping to disallowed URL");
            return;
        }
        let http = self.http.clone();
        let read_cookie = Arc::clone(&self.read_cookie);
        let referer = self.referer.clone();
        self.runtime.spawn(async move {
            let cookie = read_cookie();
            let mut req = http
                .get(parsed)
                .timeout(Duration::from_secs(10))
                .header(reqwest::header::USER_AGENT, TRACKING_USER_AGENT)
                .header(reqwest::header::ORIGIN, ORIGIN_MUSIC)
                .header(reqwest::header::REFERER, referer);

            if !cookie.is_empty() {
                req = req.header(reqwest::header::COOKIE, &cookie);
                if let Some(sapisid) = extract_sapisid(&cookie) {
                    let auth = build_sapisidhash(&sapisid, ORIGIN_MUSIC);
                    req = req.header(reqwest::header::AUTHORIZATION, auth);
                }
            }

            if let Err(err) = req.send().await {
                log::debug!("Playback tracking ping failed: {err}");
            }
        });
    }
}

#[cfg(test)]
pub(crate) mod prop_bridge {
    pub(crate) fn format_u64_to_string(value: u64) -> String {
        let mut buf = [0u8; 24];
        super::format_u64_into(value, &mut buf).to_string()
    }

    pub(crate) fn format_seconds_ms_to_string(ms: u64) -> String {
        let mut buf = [0u8; 28];
        super::format_seconds_ms_into(ms, &mut buf).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_16_char_cpn() {
        let cpn = generate_cpn();
        assert_eq!(cpn.len(), 16);
        assert!(cpn
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
    }

    #[test]
    fn builds_watchtime_url_preserving_base_params_and_setting_required_fields() {
        let base = "https://s.youtube.com/api/stats/watchtime?ns=yt&el=detailpage&docid=dQw4w9WgXcQ&ver=1";
        let built = build_watchtime_ping_url(
            base,
            "AbCdEfGhIjKlMnOp",
            10_000,
            40_500,
            40_500,
            212_000,
            30.25,
            "playing",
            false,
        )
        .expect("valid url");

        let parsed = Url::parse(&built).unwrap();
        let pairs: std::collections::BTreeMap<String, String> = parsed
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();

        assert_eq!(pairs.get("docid").map(String::as_str), Some("dQw4w9WgXcQ"));
        assert_eq!(pairs.get("ver").map(String::as_str), Some("2"));
        assert_eq!(pairs.get("c").map(String::as_str), Some("WEB_REMIX"));
        assert_eq!(
            pairs.get("cpn").map(String::as_str),
            Some("AbCdEfGhIjKlMnOp")
        );
        assert_eq!(pairs.get("st").map(String::as_str), Some("10.000"));
        assert_eq!(pairs.get("et").map(String::as_str), Some("40.500"));
        assert_eq!(pairs.get("cmt").map(String::as_str), Some("40.500"));
        assert_eq!(pairs.get("len").map(String::as_str), Some("212.000"));
        assert_eq!(pairs.get("state").map(String::as_str), Some("playing"));
        assert_eq!(pairs.get("final").map(String::as_str), Some("0"));
    }

    #[test]
    fn builds_playback_url_for_relative_path() {
        let built = build_playback_ping_url(
            "/api/stats/playback?docid=abc12345678",
            "0123456789abcdef",
            0,
            180_000,
            0.5,
            80,
            false,
        )
        .expect("relative url should normalize");

        assert!(built.starts_with("https://music.youtube.com/api/stats/playback?"));
        assert!(built.contains("c=WEB_REMIX"));
        assert!(built.contains("cpn=0123456789abcdef"));
        assert!(built.contains("volume=80"));
        assert!(built.contains("muted=0"));
    }

    #[test]
    fn computes_deterministic_sapisidhash() {
        let auth = build_sapisidhash_at("test_sapisid", "https://music.youtube.com", 1_700_000_000);
        assert!(auth.starts_with("SAPISIDHASH 1700000000_"));
        assert_eq!(auth.len(), "SAPISIDHASH 1700000000_".len() + 40);
    }

    #[test]
    fn tracking_url_allowlist_requires_https_youtube_domain() {
        for good in [
            "https://youtube.com/api/stats/playback?docid=abc",
            "https://s.youtube.com/api/stats/watchtime?docid=abc",
            "https://music.youtube.com/api/stats/playback?docid=abc",
            "/api/stats/playback?docid=abc",
        ] {
            assert!(
                normalize_tracking_url(good).is_some(),
                "expected allowed tracking url: {good}"
            );
        }

        for bad in [
            "http://s.youtube.com/api/stats/watchtime",
            "https://evil.com/api/stats/watchtime",
            "https://evil-youtube.com/api/stats/watchtime",
            "https://youtube.com.evil.com/api/stats/watchtime",
            "https://user:pass@s.youtube.com/api/stats/watchtime",
            "https://127.0.0.1/api/stats/watchtime",
            "//evil.com/api/stats/watchtime",
            "https://s.youtube.com:8443/api/stats/watchtime",
        ] {
            assert!(
                normalize_tracking_url(bad).is_none(),
                "must reject tracking url: {bad}"
            );
        }
    }
}
