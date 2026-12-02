use crate::cache::LookupCache;
use crate::error::{AppError, AppResult};
use crate::innertube::InnerTube;
use crate::lrclib::search_lrclib;
use crate::lyrics::{
    clean_provider_lyrics, decode_html_entities, decode_html_entities_cow, extract_lrc_header,
    read_lyrics_text, PREVIEW_LINES,
};
use crate::models::{
    LrclibSearch, Lyrics, LyricsCandidate, LyricsProviderFilter, LyricsSearchRequest, LyricsSource,
};
use crate::music_lyrics::fetch_music_lyrics;
use serde::Deserialize;
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinSet;
use tokio::time::Instant;

const PROVIDER_TIMEOUT: Duration = Duration::from_secs(7);
const PROVIDER_LYRIC_CACHE_TTL_MS: u64 = 15 * 60 * 1000;
const MAX_PROVIDER_RESULTS: usize = 5;
const MAX_LYRICS_PROVIDER_BYTES: usize = 2 * 1024 * 1024;
const DESKTOP_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36";

/// Collects indexed results from a `JoinSet` up to `deadline`, aborting any straggling
/// tasks once the budget expires while preserving every result that already finished.
async fn collect_ordered_before<T: Send + 'static>(
    set: &mut JoinSet<(usize, Option<T>)>,
    count: usize,
    deadline: Instant,
) -> Vec<T> {
    let mut ordered: Vec<Option<T>> = (0..count).map(|_| None).collect();
    loop {
        match tokio::time::timeout_at(deadline, set.join_next()).await {
            Ok(Some(Ok((idx, Some(item))))) => {
                if idx < ordered.len() {
                    ordered[idx] = Some(item);
                }
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => {
                set.abort_all();
                break;
            }
        }
    }
    ordered.into_iter().flatten().collect()
}

fn join_netease_artists(artists: Vec<NeteaseArtist>) -> String {
    let mut iter = artists
        .into_iter()
        .map(|a| a.name)
        .filter(|n| !n.trim().is_empty());
    let Some(mut first) = iter.next() else {
        return String::new();
    };
    for next in iter {
        first.push_str(", ");
        first.push_str(&next);
    }
    first
}

fn query_string(search: &LrclibSearch) -> String {
    match search {
        LrclibSearch::Query(q) => q.trim().to_string(),
        LrclibSearch::TrackArtist { track, artist } => {
            if artist.is_empty() {
                track.trim().to_string()
            } else {
                format!("{} {}", track.trim(), artist.trim())
            }
        }
    }
}

pub fn is_valid_qq_song_mid(mid: &str) -> bool {
    (1..=64).contains(&mid.len())
        && mid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

// ---------------------------------------------------------------------------
// NetEase Cloud Music (`music.163.com`)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct NeteaseSearchResponse {
    result: Option<NeteaseSearchResult>,
}

#[derive(Deserialize)]
struct NeteaseSearchResult {
    #[serde(default)]
    songs: Vec<NeteaseSong>,
}

#[derive(Deserialize)]
struct NeteaseSong {
    id: i64,
    name: String,
    #[serde(default)]
    ar: Vec<NeteaseArtist>,
    al: Option<NeteaseAlbum>,
    #[serde(default)]
    dt: u64,
}

#[derive(Deserialize)]
struct NeteaseArtist {
    name: String,
}

#[derive(Deserialize)]
struct NeteaseAlbum {
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct NeteaseLyricResponse {
    lrc: Option<NeteaseLyricBody>,
}

#[derive(Deserialize)]
struct NeteaseLyricBody {
    #[serde(default)]
    lyric: String,
}

pub async fn fetch_netease_lyrics(
    http: &reqwest::Client,
    cache: &LookupCache,
    song_id: i64,
    track_title: &str,
) -> AppResult<Option<Lyrics>> {
    fetch_netease_lyrics_with_timeout(http, cache, song_id, track_title, PROVIDER_TIMEOUT).await
}

async fn fetch_netease_lyrics_with_timeout(
    http: &reqwest::Client,
    cache: &LookupCache,
    song_id: i64,
    track_title: &str,
    timeout: Duration,
) -> AppResult<Option<Lyrics>> {
    if song_id <= 0 {
        return Ok(None);
    }
    let key = format!("netease_lrc:1:{song_id}");
    cache
        .cached(
            &key,
            || async {
                let url = format!("https://music.163.com/api/song/lyric?id={song_id}&lv=1");
                let resp = http
                    .get(&url)
                    .header("Referer", "https://music.163.com/")
                    .header("User-Agent", DESKTOP_UA)
                    .timeout(timeout)
                    .send()
                    .await?;
                if !resp.status().is_success() {
                    return Err(AppError::internal(format!(
                        "NetEase lyric HTTP {}",
                        resp.status().as_u16()
                    )));
                }
                let bytes = crate::read_bounded_bytes(resp, MAX_LYRICS_PROVIDER_BYTES)
                    .await
                    .map_err(AppError::internal)?;
                let parsed: NeteaseLyricResponse = serde_json::from_slice(&bytes)?;
                let raw = parsed.lrc.map(|l| l.lyric).unwrap_or_default();
                if raw.trim().is_empty() {
                    return Ok(None);
                }
                let decoded = decode_html_entities_cow(&raw);
                let lyrics =
                    clean_provider_lyrics(read_lyrics_text(&decoded, &decoded), track_title);
                if lyrics.lines.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(lyrics))
                }
            },
            |found| {
                if found.is_some() {
                    PROVIDER_LYRIC_CACHE_TTL_MS
                } else {
                    0
                }
            },
        )
        .await
}

pub async fn search_netease(
    http: &reqwest::Client,
    cache: &Arc<LookupCache>,
    query: &str,
) -> AppResult<Vec<LyricsCandidate>> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let deadline = Instant::now() + PROVIDER_TIMEOUT;
    let resp = tokio::time::timeout_at(
        deadline,
        http.post("https://music.163.com/api/cloudsearch/pc")
            .header("Referer", "https://music.163.com/")
            .header("Cookie", "NMTID=00O; os=pc")
            .header("User-Agent", DESKTOP_UA)
            .form(&[("s", q), ("type", "1"), ("limit", "5"), ("offset", "0")])
            .timeout(PROVIDER_TIMEOUT)
            .send(),
    )
    .await
    .map_err(|_| AppError::internal("NetEase search timed out"))??;
    if !resp.status().is_success() {
        return Err(AppError::internal(format!(
            "NetEase search HTTP {}",
            resp.status().as_u16()
        )));
    }
    let bytes = tokio::time::timeout_at(
        deadline,
        crate::read_bounded_bytes(resp, MAX_LYRICS_PROVIDER_BYTES),
    )
    .await
    .map_err(|_| AppError::internal("NetEase search body timed out"))?
    .map_err(AppError::internal)?;
    let parsed: NeteaseSearchResponse = serde_json::from_slice(&bytes)?;
    let songs: Vec<NeteaseSong> = parsed
        .result
        .map(|r| r.songs)
        .unwrap_or_default()
        .into_iter()
        .take(MAX_PROVIDER_RESULTS)
        .collect();

    if songs.is_empty() {
        return Ok(Vec::new());
    }

    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Ok(Vec::new());
    }

    let count = songs.len();
    let mut set = JoinSet::new();
    for (idx, song) in songs.into_iter().enumerate() {
        let http_c = http.clone();
        let cache_c = Arc::clone(cache);
        set.spawn(async move {
            let candidate =
                fetch_netease_lyrics_with_timeout(&http_c, &cache_c, song.id, &song.name, remaining)
                    .await
                    .ok()
                    .flatten()
                    .map(|lyrics| {
                        let artist_name = join_netease_artists(song.ar);
                        let album_name = song
                            .al
                            .map(|a| a.name.trim().to_string())
                            .filter(|n| !n.is_empty());
                        let line_count = lyrics.lines.len();
                        let preview = lyrics.lines.into_iter().take(PREVIEW_LINES).collect();
                        LyricsCandidate {
                            provider: LyricsSource::Netease,
                            id: song.id.to_string(),
                            track_name: song.name,
                            artist_name,
                            album_name,
                            duration_sec: (song.dt as f64) / 1000.0,
                            synced: lyrics.synced,
                            line_count,
                            preview,
                        }
                    });
            (idx, candidate)
        });
    }

    Ok(collect_ordered_before(&mut set, count, deadline).await)
}

// ---------------------------------------------------------------------------
// QQ Music / Tencent Music (`c.y.qq.com`)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct QqSmartboxResponse {
    data: Option<QqSmartboxData>,
}

#[derive(Deserialize)]
struct QqSmartboxData {
    song: Option<QqSmartboxSongList>,
}

#[derive(Deserialize)]
struct QqSmartboxSongList {
    #[serde(default)]
    itemlist: Vec<QqSmartboxSong>,
}

#[derive(Deserialize)]
struct QqSmartboxSong {
    mid: String,
    name: String,
    #[serde(default)]
    singer: String,
}

#[derive(Deserialize)]
struct QqLyricResponse {
    #[serde(default)]
    retcode: i64,
    #[serde(default)]
    lyric: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CachedQqLyrics {
    lyrics: Lyrics,
    album: Option<String>,
}

async fn fetch_qqmusic_with_meta(
    http: &reqwest::Client,
    cache: &LookupCache,
    song_mid: &str,
    track_title: &str,
    timeout: Duration,
) -> AppResult<Option<CachedQqLyrics>> {
    if !is_valid_qq_song_mid(song_mid) {
        return Ok(None);
    }
    let key = format!("qq_lrc:1:{song_mid}");
    cache
        .cached(
            &key,
            || async {
                // `song_mid` is strictly validated `[A-Za-z0-9_-]{1,64}` so direct formatting is safe.
                let url = format!(
                    "https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg?songmid={song_mid}&format=json&nobase64=1&g_tk=5381"
                );
                let resp = http
                    .get(&url)
                    .header("Referer", "https://y.qq.com/")
                    .header("User-Agent", DESKTOP_UA)
                    .timeout(timeout)
                    .send()
                    .await?;
                if !resp.status().is_success() {
                    return Err(AppError::internal(format!(
                        "QQ Music lyric HTTP {}",
                        resp.status().as_u16()
                    )));
                }
                let bytes = crate::read_bounded_bytes(resp, MAX_LYRICS_PROVIDER_BYTES)
                    .await
                    .map_err(AppError::internal)?;
                let parsed: QqLyricResponse = serde_json::from_slice(&bytes)?;
                if parsed.retcode != 0 || parsed.lyric.trim().is_empty() {
                    return Ok(None);
                }
                let decoded = decode_html_entities_cow(&parsed.lyric);
                let album = extract_lrc_header(&decoded, "al");
                let lyrics =
                    clean_provider_lyrics(read_lyrics_text(&decoded, &decoded), track_title);
                if lyrics.lines.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(CachedQqLyrics { lyrics, album }))
                }
            },
            |found| {
                if found.is_some() {
                    PROVIDER_LYRIC_CACHE_TTL_MS
                } else {
                    0
                }
            },
        )
        .await
}

pub async fn fetch_qqmusic_lyrics(
    http: &reqwest::Client,
    cache: &LookupCache,
    song_mid: &str,
) -> AppResult<Option<Lyrics>> {
    Ok(
        fetch_qqmusic_with_meta(http, cache, song_mid, "", PROVIDER_TIMEOUT)
            .await?
            .map(|c| c.lyrics),
    )
}

pub async fn search_qqmusic(
    http: &reqwest::Client,
    cache: &Arc<LookupCache>,
    query: &str,
) -> AppResult<Vec<LyricsCandidate>> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let deadline = Instant::now() + PROVIDER_TIMEOUT;
    let mut url = url::Url::parse("https://c.y.qq.com/splcloud/fcgi-bin/smartbox_new.fcg")
        .map_err(|e| AppError::internal(e.to_string()))?;
    url.query_pairs_mut()
        .append_pair("key", q)
        .append_pair("format", "json");

    let resp = tokio::time::timeout_at(
        deadline,
        http.get(url.as_str())
            .header("Referer", "https://y.qq.com/")
            .header("User-Agent", DESKTOP_UA)
            .timeout(PROVIDER_TIMEOUT)
            .send(),
    )
    .await
    .map_err(|_| AppError::internal("QQ Music search timed out"))??;
    if !resp.status().is_success() {
        return Err(AppError::internal(format!(
            "QQ Music search HTTP {}",
            resp.status().as_u16()
        )));
    }
    let bytes = tokio::time::timeout_at(
        deadline,
        crate::read_bounded_bytes(resp, MAX_LYRICS_PROVIDER_BYTES),
    )
    .await
    .map_err(|_| AppError::internal("QQ Music search body timed out"))?
    .map_err(AppError::internal)?;
    let parsed: QqSmartboxResponse = serde_json::from_slice(&bytes)?;
    let songs: Vec<QqSmartboxSong> = parsed
        .data
        .and_then(|d| d.song)
        .map(|s| s.itemlist)
        .unwrap_or_default()
        .into_iter()
        .filter(|s| is_valid_qq_song_mid(&s.mid))
        .take(MAX_PROVIDER_RESULTS)
        .collect();

    if songs.is_empty() {
        return Ok(Vec::new());
    }

    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Ok(Vec::new());
    }

    let count = songs.len();
    let mut set = JoinSet::new();
    for (idx, song) in songs.into_iter().enumerate() {
        let http_c = http.clone();
        let cache_c = Arc::clone(cache);
        set.spawn(async move {
            let candidate =
                fetch_qqmusic_with_meta(&http_c, &cache_c, &song.mid, &song.name, remaining)
                    .await
                    .ok()
                    .flatten()
                    .map(|found| {
                        let line_count = found.lyrics.lines.len();
                        let preview = found.lyrics.lines.into_iter().take(PREVIEW_LINES).collect();
                        LyricsCandidate {
                            provider: LyricsSource::Qqmusic,
                            id: song.mid,
                            track_name: decode_html_entities(&song.name),
                            artist_name: decode_html_entities(&song.singer),
                            album_name: found.album,
                            duration_sec: 0.0,
                            synced: found.lyrics.synced,
                            line_count,
                            preview,
                        }
                    });
            (idx, candidate)
        });
    }

    Ok(collect_ordered_before(&mut set, count, deadline).await)
}

// ---------------------------------------------------------------------------
// Unified Parallel Multi-Provider Search
// ---------------------------------------------------------------------------

async fn search_lrclib_candidates(
    http: &reqwest::Client,
    search: &LrclibSearch,
) -> AppResult<Vec<LyricsCandidate>> {
    let deadline = Instant::now() + PROVIDER_TIMEOUT;
    let mut found = tokio::time::timeout_at(deadline, search_lrclib(http, search))
        .await
        .map_err(|_| AppError::internal("LRCLIB search timed out"))??;

    // Fallback to broad query when structured TrackArtist yields no matches,
    // bounded by the same single-provider deadline so worst-case latency never doubles.
    if found.is_empty() {
        if let LrclibSearch::TrackArtist { track, artist } = search {
            if !deadline.saturating_duration_since(Instant::now()).is_zero() {
                let combined = LrclibSearch::Query(format!("{track} {artist}").trim().to_string());
                found = tokio::time::timeout_at(deadline, search_lrclib(http, &combined))
                    .await
                    .map_err(|_| AppError::internal("LRCLIB fallback timed out"))??;
            }
        }
    }

    Ok(found
        .into_iter()
        .map(|c| LyricsCandidate {
            provider: LyricsSource::Lrclib,
            id: c.id.to_string(),
            track_name: c.track_name,
            artist_name: c.artist_name,
            album_name: c.album_name,
            duration_sec: c.duration_sec,
            synced: c.synced,
            line_count: c.line_count,
            preview: c.preview,
        })
        .collect())
}

pub async fn search_lyrics_all(
    yt: &InnerTube,
    cache: &Arc<LookupCache>,
    req: &LyricsSearchRequest,
) -> AppResult<Vec<LyricsCandidate>> {
    let http = yt.http();
    let q_str = query_string(&req.query);

    match req.provider {
        LyricsProviderFilter::Lrclib => search_lrclib_candidates(http, &req.query).await,
        LyricsProviderFilter::Netease => search_netease(http, cache, &q_str).await,
        LyricsProviderFilter::Qqmusic => search_qqmusic(http, cache, &q_str).await,
        LyricsProviderFilter::All => {
            let (yt_res, lrclib_res, netease_res, qq_res) = tokio::join!(
                async {
                    let vid = req.video_id.as_deref()?;
                    tokio::time::timeout(PROVIDER_TIMEOUT, fetch_music_lyrics(yt, cache, vid))
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .flatten()
                        .filter(|ml| ml.synced && !ml.lines.is_empty())
                        .map(|ml| {
                            let line_count = ml.lines.len();
                            let preview = ml.lines.into_iter().take(PREVIEW_LINES).collect();
                            LyricsCandidate {
                                provider: LyricsSource::Ytmusic,
                                id: vid.to_string(),
                                track_name: "YouTube Music 공식 싱크 가사".to_string(),
                                artist_name: ml.credit,
                                album_name: None,
                                duration_sec: 0.0,
                                synced: true,
                                line_count,
                                preview,
                            }
                        })
                },
                search_lrclib_candidates(http, &req.query),
                search_netease(http, cache, &q_str),
                search_qqmusic(http, cache, &q_str),
            );

            let mut out = Vec::new();
            if let Some(yt_cand) = yt_res {
                out.push(yt_cand);
            }

            let mut any_ok = !out.is_empty();
            let mut last_err: Option<AppError> = None;
            for res in [lrclib_res, netease_res, qq_res] {
                match res {
                    Ok(list) => {
                        any_ok = true;
                        out.extend(list);
                    }
                    Err(err) => {
                        log::debug!("Lyrics provider search error: {err}");
                        last_err = Some(err);
                    }
                }
            }

            if !any_ok {
                if let Some(err) = last_err {
                    return Err(err);
                }
            }
            Ok(out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_qq_song_mid_strictly() {
        assert!(is_valid_qq_song_mid("002LlmSy2xQwV5"));
        assert!(is_valid_qq_song_mid("000qLNqZ3SXnhg"));
        assert!(!is_valid_qq_song_mid(""));
        assert!(!is_valid_qq_song_mid("../etc/passwd"));
        assert!(!is_valid_qq_song_mid("abc&format=xml"));
    }

    #[tokio::test]
    async fn deadline_fanout_preserves_fast_results_and_aborts_stragglers() {
        let mut set: JoinSet<(usize, Option<&'static str>)> = JoinSet::new();
        set.spawn(async {
            tokio::time::sleep(Duration::from_millis(15)).await;
            (2, Some("third"))
        });
        set.spawn(async {
            // Hung straggler well beyond the deadline
            tokio::time::sleep(Duration::from_secs(30)).await;
            (1, Some("hung"))
        });
        set.spawn(async {
            tokio::time::sleep(Duration::from_millis(5)).await;
            (0, Some("first"))
        });

        let start = Instant::now();
        let deadline = start + Duration::from_millis(80);
        let collected = collect_ordered_before(&mut set, 3, deadline).await;
        assert_eq!(collected, vec!["first", "third"]);
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "straggler must be aborted at deadline"
        );
    }

    #[tokio::test]
    #[ignore = "live network check against NetEase and QQ Music"]
    async fn live_search_netease_and_qqmusic_returns_synced_lyrics() {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap();
        let db = std::sync::Arc::new(crate::db::Database::open_in_memory().unwrap());
        let cache = Arc::new(LookupCache::new(db));

        let ne = search_netease(&http, &cache, "IU Love wins all")
            .await
            .expect("netease search");
        println!("NetEase hits: {}", ne.len());
        assert!(!ne.is_empty(), "expected NetEase results");
        assert!(ne[0].synced, "expected synced NetEase lyrics");
        println!("NetEase[0]: {} / {} ({} lines)", ne[0].track_name, ne[0].artist_name, ne[0].line_count);

        let qq = search_qqmusic(&http, &cache, "IU Love wins all")
            .await
            .expect("qq search");
        println!("QQ hits: {}", qq.len());
        assert!(!qq.is_empty(), "expected QQ Music results");
        assert!(qq[0].synced, "expected synced QQ lyrics");
        println!("QQ[0]: {} / {} ({} lines)", qq[0].track_name, qq[0].artist_name, qq[0].line_count);
    }
}
