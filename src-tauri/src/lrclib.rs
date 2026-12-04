use crate::error::{AppError, AppResult};
use crate::lyrics::{read_lyrics_text, PREVIEW_LINES};
use crate::models::{LrclibSearch, Lyrics, LyricsCandidate, LyricsSource};
use serde::Deserialize;

const LRCLIB_API: &str = "https://lrclib.net/api";
const LRCLIB_UA: &str = concat!("MeloDesk/", env!("CARGO_PKG_VERSION"));
const MAX_LRCLIB_BYTES: usize = 2 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LrclibRecord {
    id: i64,
    track_name: String,
    artist_name: String,
    album_name: Option<String>,
    duration: f64,
    synced_lyrics: Option<String>,
    plain_lyrics: Option<String>,
}

fn lyrics_of(record: &LrclibRecord) -> Lyrics {
    read_lyrics_text(
        record.synced_lyrics.as_deref().unwrap_or(""),
        record.plain_lyrics.as_deref().unwrap_or(""),
    )
}

pub async fn search_lrclib(
    http: &reqwest::Client,
    search: &LrclibSearch,
) -> AppResult<Vec<LyricsCandidate>> {
    let mut url = url::Url::parse(&format!("{LRCLIB_API}/search"))
        .map_err(|e| AppError::internal(e.to_string()))?;
    {
        let mut pairs = url.query_pairs_mut();
        match search {
            LrclibSearch::Query(q) => {
                pairs.append_pair("q", q);
            }
            LrclibSearch::TrackArtist { track, artist } => {
                pairs.append_pair("track_name", track);
                pairs.append_pair("artist_name", artist);
            }
        }
    }

    let records: Vec<LrclibRecord> = request(http, url.as_str()).await?.unwrap_or_default();
    let mut candidates = Vec::with_capacity(records.len());
    for record in records {
        let lyrics = lyrics_of(&record);
        if lyrics.lines.is_empty() {
            continue;
        }
        let line_count = lyrics.lines.len();
        let preview = lyrics.lines.into_iter().take(PREVIEW_LINES).collect();
        candidates.push(LyricsCandidate {
            provider: LyricsSource::Lrclib,
            id: record.id.to_string(),
            track_name: record.track_name,
            artist_name: record.artist_name,
            album_name: record.album_name,
            duration_sec: record.duration,
            synced: lyrics.synced,
            line_count,
            preview,
        });
    }
    Ok(candidates)
}

pub async fn fetch_lrclib_lyrics(http: &reqwest::Client, id: i64) -> AppResult<Option<Lyrics>> {
    if id <= 0 {
        return Ok(None);
    }
    let url = format!("{LRCLIB_API}/get/{id}");
    let Some(record): Option<LrclibRecord> = request(http, &url).await? else {
        return Ok(None);
    };
    let lyrics = lyrics_of(&record);
    if lyrics.lines.is_empty() {
        Ok(None)
    } else {
        Ok(Some(lyrics))
    }
}

async fn request<T: serde::de::DeserializeOwned>(
    http: &reqwest::Client,
    url: &str,
) -> AppResult<Option<T>> {
    let resp = http.get(url).header("User-Agent", LRCLIB_UA).send().await?;
    if resp.status().as_u16() == 404 {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(AppError::internal(format!(
            "LRCLIB request failed: {}",
            resp.status()
        )));
    }
    let bytes = crate::read_bounded_bytes(resp, MAX_LRCLIB_BYTES)
        .await
        .map_err(AppError::internal)?;
    Ok(Some(serde_json::from_slice::<T>(&bytes)?))
}

#[cfg(test)]
pub(crate) mod prop_bridge {
    pub(crate) const LRCLIB_UA: &str = super::LRCLIB_UA;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lrclib_user_agent_matches_cargo_package_version() {
        let pkg_ver = env!("CARGO_PKG_VERSION");
        assert!(!pkg_ver.is_empty());
        assert_eq!(LRCLIB_UA, format!("MeloDesk/{pkg_ver}"));
    }
}
