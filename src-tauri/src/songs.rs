use crate::cache::LookupCache;
use crate::db::Database;
use crate::error::AppResult;
use crate::innertube::InnerTube;
use crate::lyrics_store::{find_videos_with_lyrics, read_lyrics};
use crate::models::{is_video_id, Song, SongSearchPage, SongSearchResult, Track, TrackInfo};
use crate::music_lyrics::fetch_music_lyrics;
use crate::oembed::{fetch_video_meta, VideoMeta};
use crate::search::SearchService;
use crate::track_info::fetch_track_info;

use std::sync::Arc;
use tokio::task::JoinSet;

const TRACK_LOOKUPS_AT_ONCE: usize = 8;

async fn fetch_meta_and_info(
    cache: &LookupCache,
    yt: &InnerTube,
    video_id: &str,
) -> Option<(VideoMeta, Option<TrackInfo>)> {
    let (meta_res, info_res) = tokio::join!(
        fetch_video_meta(yt.http(), cache, video_id),
        fetch_track_info(yt, cache, video_id)
    );
    let meta = meta_res.unwrap_or(VideoMeta::Restricted);
    if matches!(meta, VideoMeta::Missing) {
        return None;
    }
    Some((meta, info_res.ok().flatten()))
}

pub async fn find_song(
    db: &Database,
    cache: &LookupCache,
    yt: &InnerTube,
    video_id: &str,
    offer_lyrics: bool,
) -> AppResult<Option<Song>> {
    if !is_video_id(video_id) {
        return Ok(None);
    }

    let snapshot = read_lyrics(db, video_id)?;
    let should_offer = offer_lyrics && snapshot.lyrics.is_none();

    let (meta_info, offered_res) = tokio::join!(
        fetch_meta_and_info(cache, yt, video_id),
        async {
            if should_offer {
                fetch_music_lyrics(yt, cache, video_id).await.ok().flatten()
            } else {
                None
            }
        }
    );

    let (meta, info) = match meta_info {
        Some(pair) => pair,
        // 삭제 직후에도 로컬 버전 기록을 열고 복원할 수 있어야 한다.
        None if snapshot.lyrics.is_some() || snapshot.lyrics_version != 0 => (VideoMeta::Restricted, None),
        None => return Ok(None),
    };

    let (title, artist, artists, art_track) = match meta {
        VideoMeta::Found {
            title,
            author,
            art_track,
        } => (title, author.clone(), vec![author], Some(art_track)),
        _ => (
            video_id.to_string(),
            "영상 정보를 불러올 수 없습니다".to_string(),
            Vec::new(),
            Some(false),
        ),
    };

    let mut song = Song {
        video_id: video_id.to_string(),
        title,
        artist,
        artists,
        art_track,
        lines: Vec::new(),
        lyrics_synced: true,
        lyrics_version: snapshot.lyrics_version,
        info: None,
        lyrics_source: None,
        music_lyrics: None,
    };

    if let Some(info) = info {
        song.title = info.title.clone();
        song.art_track = Some(true);
        if !info.artists.is_empty() {
            song.artist = info.artists.join(", ");
            song.artists = info.artists.clone();
        }
        song.info = Some(info);
    }

    if let Some(lyrics) = snapshot.lyrics {
        song.lines = lyrics.lines;
        song.lyrics_synced = lyrics.synced;
        song.lyrics_source = Some(lyrics.source);
    } else if let Some(offered) = offered_res {
        song.music_lyrics = Some(offered);
    }

    Ok(Some(song))
}

pub async fn find_songs(
    db: &Database,
    search: &SearchService,
    query: &str,
    offset: usize,
    limit: usize,
) -> AppResult<SongSearchPage> {
    let page = search.search_songs(query, offset, limit).await?;
    let ids: Vec<&str> = page.hits.iter().map(|h| h.video_id.as_str()).collect();
    let with_lyrics = find_videos_with_lyrics(db, &ids)?;
    let results = page
        .hits
        .into_iter()
        .map(|hit| SongSearchResult {
            has_lyrics: with_lyrics.contains(&hit.video_id),
            video_id: hit.video_id,
            title: hit.title,
            artist: hit.artist,
            duration_sec: hit.duration_sec,
            art_track: hit.art_track,
            plays: hit.plays,
        })
        .collect();
    Ok(SongSearchPage {
        results,
        has_more: page.has_more,
    })
}

async fn find_track(cache: &LookupCache, yt: &InnerTube, video_id: &str) -> Option<Track> {
    let (meta, info) = fetch_meta_and_info(cache, yt, video_id).await?;
    let (found_title, found_author, found_art) = match meta {
        VideoMeta::Found {
            title,
            author,
            art_track,
        } => (Some(title), author, Some(art_track)),
        _ => (None, String::new(), None),
    };

    if let Some(info) = info {
        let artist = if !info.artists.is_empty() {
            info.artists.join(", ")
        } else {
            found_author
        };
        return Some(Track {
            video_id: video_id.to_string(),
            set_video_id: None,
            title: info.title,
            artist,
            duration_sec: (info.duration_sec > 0).then_some(info.duration_sec),
            art_track: Some(true),
            rank: None,
            rank_trend: None,
            plays: None,
        });
    }

    found_title.map(|title| Track {
        video_id: video_id.to_string(),
        set_video_id: None,
        title,
        artist: found_author,
        duration_sec: None,
        art_track: found_art,
        rank: None,
        rank_trend: None,
        plays: None,
    })
}

/// Fetches track metadata for saved-lyrics songs using a sliding concurrency window of
/// `TRACK_LOOKUPS_AT_ONCE` (eliminating fixed-chunk tail-latency barriers, B5).
pub async fn find_songs_with_lyrics(
    cache: &Arc<LookupCache>,
    yt: &Arc<InnerTube>,
    video_ids: Vec<String>,
) -> Vec<Track> {
    let mut ordered: Vec<Option<Track>> = vec![None; video_ids.len()];
    let mut set = JoinSet::new();
    let mut iter = video_ids.iter().cloned().enumerate();

    let spawn_next = |set: &mut JoinSet<(usize, Option<Track>)>, idx: usize, vid: String| {
        let cache_c = Arc::clone(cache);
        let yt_c = Arc::clone(yt);
        set.spawn(async move { (idx, find_track(&cache_c, &yt_c, &vid).await) });
    };

    for _ in 0..TRACK_LOOKUPS_AT_ONCE {
        if let Some((idx, vid)) = iter.next() {
            spawn_next(&mut set, idx, vid);
        }
    }

    while let Some(res) = set.join_next().await {
        if let Ok((idx, track)) = res {
            ordered[idx] = track;
        }
        if let Some((idx, vid)) = iter.next() {
            spawn_next(&mut set, idx, vid);
        }
    }

    // Metadata is optional. A failed lookup must not hide locally saved lyrics.
    ordered.into_iter().zip(video_ids).map(|(track, video_id)| {
        track.unwrap_or_else(|| unavailable_track(video_id))
    }).collect()
}

pub(crate) fn unavailable_track(video_id: String) -> Track {
    Track {
        title: video_id.clone(),
        video_id,
        set_video_id: None,
        artist: "곡 정보를 불러올 수 없습니다".into(),
        duration_sec: None,
        art_track: None,
        rank: None,
        rank_trend: None,
        plays: None,
    }
}
