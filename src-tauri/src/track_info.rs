use crate::cache::{LookupCache, LOOKUP_TTL_MS};
use crate::error::{AppError, AppResult};
use crate::innertube::{browse_page_type, runs_text, ClientKind, InnerTube};
use crate::models::{Credit, TrackInfo, ART_TRACK_DESCRIPTION};
use crate::music::{
    extract_album_id_from_renderer, is_album_browse_id, normalize_artist_browse_id,
    resolve_panel_videos,
};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::BTreeMap;

const RELEASE_DATE_PREFIX: &str = "Released on:";
const BYLINE_SECTION: &str = "•";

pub async fn fetch_track_info(
    yt: &InnerTube,
    cache: &LookupCache,
    video_id: &str,
) -> AppResult<Option<TrackInfo>> {
    let key = format!("track:2:{video_id}");
    cache
        .cached(&key, || load_track_info(yt, video_id), |_| LOOKUP_TTL_MS)
        .await
}

async fn load_track_info(yt: &InnerTube, video_id: &str) -> AppResult<Option<TrackInfo>> {
    let (basic_res, listing_res) = tokio::join!(
        fetch_basic_info(yt, video_id),
        fetch_music_listing(yt, video_id)
    );
    let basic = basic_res?;
    let listing = listing_res.ok().flatten();

    if basic.video_id.is_empty() {
        return Err(AppError::internal("곡 정보를 받지 못했습니다."));
    }
    let Some(short_desc) = basic.short_description.filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let Some(mut info) = parse_art_track_description(&short_desc, basic.duration_sec) else {
        return Ok(None);
    };

    if let Some(listing) = listing {
        if !listing.title.is_empty() {
            info.title = listing.title;
        }
        if !listing.artists.is_empty() {
            info.artists = listing.artists;
        }
        info.album_id = listing.album_id;
        info.artist_ids = listing.artist_ids;
    }
    Ok(Some(info))
}

struct BasicInfo {
    video_id: String,
    short_description: Option<String>,
    duration_sec: u64,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlayerBasicPayload<'a> {
    #[serde(borrow)]
    video_details: Option<PlayerBasicDetails<'a>>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlayerBasicDetails<'a> {
    #[serde(borrow, default)]
    video_id: Cow<'a, str>,
    #[serde(borrow)]
    short_description: Option<Cow<'a, str>>,
    #[serde(default, deserialize_with = "deserialize_opt_u64")]
    length_seconds: Option<u64>,
}

fn deserialize_opt_u64<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    struct LenVisitor;
    impl serde::de::Visitor<'_> for LenVisitor {
        type Value = Option<u64>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("u64 or numeric string")
        }
        fn visit_u64<E>(self, v: u64) -> Result<Self::Value, E> {
            Ok(Some(v))
        }
        fn visit_i64<E>(self, v: i64) -> Result<Self::Value, E> {
            Ok(u64::try_from(v).ok())
        }
        fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
            Ok(v.parse::<u64>().ok())
        }
        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
    }
    d.deserialize_any(LenVisitor)
}

async fn fetch_basic_info(yt: &InnerTube, video_id: &str) -> AppResult<BasicInfo> {
    let bytes = yt
        .execute_bytes(
            ClientKind::Web,
            "/player",
            json!({
                "videoId": video_id,
                "racyCheckOk": true,
                "contentCheckOk": true
            }),
        )
        .await?;

    let payload: PlayerBasicPayload<'_> = serde_json::from_slice(&bytes)?;
    let Some(details) = payload.video_details else {
        return Ok(BasicInfo {
            video_id: String::new(),
            short_description: None,
            duration_sec: 0,
        });
    };

    Ok(BasicInfo {
        video_id: details.video_id.into_owned(),
        short_description: details.short_description.map(Cow::into_owned),
        duration_sec: details.length_seconds.unwrap_or(0),
    })
}

struct MusicListing {
    title: String,
    artists: Vec<String>,
    album_id: Option<String>,
    artist_ids: BTreeMap<String, String>,
}

fn is_artist_separator(text: &str) -> bool {
    matches!(text, "," | "&" | "및" | "and")
}

/// Zero-regex parser equivalent to `^([^()]+?)\s*\(([^()]+)\)$`.
fn split_name_with_alias(text: &str) -> Option<(&str, &str)> {
    let without_close = text.strip_suffix(')')?;
    let (left, right) = without_close.split_once('(')?;
    if left.is_empty() || right.is_empty() || left.contains(')') || right.contains(['(', ')']) {
        return None;
    }
    Some((left.trim_end(), right.trim()))
}

async fn fetch_music_listing(yt: &InnerTube, video_id: &str) -> AppResult<Option<MusicListing>> {
    let data = yt.execute_next_video(video_id).await?;
    let candidates = resolve_panel_videos(&data, video_id);
    let Some(&video) = candidates.first() else {
        return Ok(None);
    };

    let mut artists: Vec<String> = Vec::new();
    let mut artist_ids = BTreeMap::new();
    let mut alias_ids = BTreeMap::new();
    let mut album_id: Option<String> = None;
    let mut in_artists = true;

    if let Some(runs) = video
        .get("longBylineText")
        .and_then(|v| v.get("runs"))
        .and_then(Value::as_array)
    {
        for run in runs {
            let text = run
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if text == BYLINE_SECTION {
                in_artists = false;
            } else if !in_artists {
                if album_id.is_none() {
                    album_id = album_id_of(run);
                }
            } else if !text.is_empty() && !is_artist_separator(text) {
                if !artists.iter().any(|existing| existing == text) {
                    artists.push(text.to_string());
                }
                if let Some(id) = artist_id_of(run) {
                    artist_ids.insert(text.to_string(), id.clone());
                    if let Some((primary, alias)) = split_name_with_alias(text) {
                        for part in [primary.trim(), alias] {
                            if !part.is_empty() {
                                alias_ids.insert(part.to_string(), id.clone());
                            }
                        }
                    }
                }
            }
        }
    }

    if album_id.is_none() {
        album_id = candidates
            .iter()
            .find_map(|v| extract_album_id_from_renderer(v));
    }

    for name in &artists {
        alias_ids.remove(name);
    }
    let mut merged = alias_ids;
    for (k, v) in artist_ids {
        merged.insert(k, v);
    }

    let title = runs_text(video.get("title"));

    Ok(Some(MusicListing {
        title,
        artists,
        album_id,
        artist_ids: merged,
    }))
}

fn album_id_of(run: &Value) -> Option<String> {
    let endpoint = run.get("navigationEndpoint")?.get("browseEndpoint")?;
    let id = endpoint.get("browseId")?.as_str()?;
    if is_album_browse_id(id)
        && matches!(browse_page_type(endpoint), Some("MUSIC_PAGE_TYPE_ALBUM") | None)
    {
        Some(id.to_string())
    } else {
        None
    }
}

fn artist_id_of(run: &Value) -> Option<String> {
    let endpoint = run.get("navigationEndpoint")?.get("browseEndpoint")?;
    let id = endpoint.get("browseId")?.as_str()?;
    if matches!(
        browse_page_type(endpoint),
        Some(
            "MUSIC_PAGE_TYPE_ARTIST"
                | "MUSIC_PAGE_TYPE_LIBRARY_ARTIST"
                | "MUSIC_PAGE_TYPE_USER_CHANNEL"
        ) | None
    ) {
        normalize_artist_browse_id(id).map(str::to_string)
    } else {
        None
    }
}

fn join_block_lines<'a>(lines: &[&'a str]) -> Cow<'a, str> {
    if lines.len() == 1 {
        Cow::Borrowed(lines[0])
    } else {
        Cow::Owned(lines.join("\n"))
    }
}

fn parse_art_track_description(description: &str, duration_sec: u64) -> Option<TrackInfo> {
    // Split on blank lines (`\n\s*\n`) directly without copying the whole string or running regexes.
    let mut blocks: Vec<Vec<&str>> = Vec::with_capacity(8);
    let mut current: Vec<&str> = Vec::new();
    for raw_line in description.split('\n') {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            if !current.is_empty() {
                blocks.push(std::mem::take(&mut current));
            }
        } else {
            current.push(trimmed);
        }
    }
    if !current.is_empty() {
        blocks.push(current);
    }
    if blocks.len() < 3 {
        return None;
    }

    let provider = join_block_lines(&blocks[0]);
    if !provider.starts_with(ART_TRACK_DESCRIPTION) {
        return None;
    }
    let heading = join_block_lines(&blocks[1]);
    let album = join_block_lines(&blocks[2]);

    let mut heading_parts = heading.split(" · ").map(str::trim);
    let title = heading_parts.next().unwrap_or("").to_string();
    let contributors = unique_non_empty_strs(heading_parts);

    let mut info = TrackInfo {
        title,
        artists: contributors.clone(),
        contributors,
        album: album.into_owned(),
        album_id: None,
        artist_ids: BTreeMap::new(),
        distributor: provider[ART_TRACK_DESCRIPTION.len()..].trim().to_string(),
        release_date: None,
        copyrights: Vec::new(),
        credits: Vec::new(),
        duration_sec,
    };

    for block in &blocks[3..] {
        for &text in block {
            if text.starts_with('℗') || text.starts_with('©') {
                info.copyrights.push(text.to_string());
            } else if let Some(rest) = text.strip_prefix(RELEASE_DATE_PREFIX) {
                info.release_date = Some(rest.trim().to_string());
            } else if let Some((raw_role, raw_name)) = text.split_once(':') {
                let name = raw_name.trim();
                if !raw_role.is_empty() && !name.is_empty() {
                    add_credit(&mut info.credits, raw_role.trim(), name);
                }
            }
        }
    }

    Some(info)
}

fn unique_non_empty_strs<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for n in names {
        if !n.is_empty() && !out.iter().any(|existing| existing == n) {
            out.push(n.to_string());
        }
    }
    out
}

fn add_credit(credits: &mut Vec<Credit>, role: &str, name: &str) {
    if let Some(existing) = credits.iter_mut().find(|c| c.role == role) {
        if !existing.names.iter().any(|n| n == name) {
            existing.names.push(name.to_string());
        }
    } else {
        credits.push(Credit {
            role: role.to_string(),
            names: vec![name.to_string()],
        });
    }
}

#[cfg(test)]
pub(crate) mod prop_bridge {
    use super::*;

    pub(crate) fn parse_player_basic_bytes(
        bytes: &[u8],
    ) -> serde_json::Result<(String, Option<String>, u64)> {
        let payload: PlayerBasicPayload<'_> = serde_json::from_slice(bytes)?;
        let Some(details) = payload.video_details else {
            return Ok((String::new(), None, 0));
        };
        Ok((
            details.video_id.into_owned(),
            details.short_description.map(Cow::into_owned),
            details.length_seconds.unwrap_or(0),
        ))
    }
    pub(crate) fn artist_id_of(run: &Value) -> Option<String> {
        super::artist_id_of(run)
    }
    pub(crate) fn album_id_of(run: &Value) -> Option<String> {
        super::album_id_of(run)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_art_track_description_accurately() {
        let desc = "Provided to YouTube by DistroKid\n\nSong Title · Artist A · Artist B · Artist A\n\nAlbum Name\n\n℗ 2026 Label\n\nReleased on: 2026-11-06\n\nComposer: Person 1\nComposer: Person 2\nLyricist: Person 1\n\nAuto-generated by YouTube.";
        let info = parse_art_track_description(desc, 210).unwrap();
        assert_eq!(info.title, "Song Title");
        assert_eq!(info.contributors, vec!["Artist A", "Artist B"]);
        assert_eq!(info.album, "Album Name");
        assert_eq!(info.distributor, "DistroKid");
        assert_eq!(info.release_date.as_deref(), Some("2026-11-06"));
        assert_eq!(info.copyrights, vec!["℗ 2026 Label"]);
        assert_eq!(info.credits.len(), 2);
        assert_eq!(info.credits[0].role, "Composer");
        assert_eq!(info.credits[0].names, vec!["Person 1", "Person 2"]);
    }
}
