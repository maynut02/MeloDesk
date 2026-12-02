use crate::cache::LookupCache;
use crate::db::Database;
use crate::error::AppResult;
use crate::innertube::InnerTube;
use crate::lyrics_store::{find_videos_with_lyrics, list_videos_with_lyrics, read_lyrics};
use crate::models::{is_video_id, Song, SongSearchPage, SongSearchResult, Track};
use crate::music_lyrics::fetch_music_lyrics;
use crate::oembed::{fetch_video_meta, VideoMeta};
use crate::search::SearchService;
use crate::track_info::fetch_track_info;

use std::sync::Arc;
use tokio::task::JoinSet;

const TRACK_LOOKUPS_AT_ONCE: usize = 8;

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

    let stored_lyrics = read_lyrics(db, video_id)?;
    let should_offer = offer_lyrics && stored_lyrics.is_none();

    let (meta_res, info_res, offered_res) = tokio::join!(
        fetch_video_meta(yt.http(), cache, video_id),
        fetch_track_info(yt, cache, video_id),
        async {
            if should_offer {
                fetch_music_lyrics(yt, cache, video_id).await.ok().flatten()
            } else {
                None
            }
        }
    );

    let meta = meta_res.unwrap_or(VideoMeta::Restricted);
    if matches!(meta, VideoMeta::Missing) {
        return Ok(None);
    }
    let info = info_res.ok().flatten();

    let mut song = match meta {
        VideoMeta::Found {
            title,
            author,
            art_track,
        } => Song {
            video_id: video_id.to_string(),
            title,
            artist: author.clone(),
            artists: vec![author],
            art_track: Some(art_track),
            lines: Vec::new(),
            lyrics_synced: true,
            info: None,
            lyrics_source: None,
            music_lyrics: None,
        },
        _ => Song {
            video_id: video_id.to_string(),
            title: video_id.to_string(),
            artist: "영상 정보를 불러올 수 없습니다".to_string(),
            artists: Vec::new(),
            art_track: Some(false),
            lines: Vec::new(),
            lyrics_synced: true,
            info: None,
            lyrics_source: None,
            music_lyrics: None,
        },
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

    if let Some(lyrics) = stored_lyrics {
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
        })
        .collect();
    Ok(SongSearchPage {
        results,
        has_more: page.has_more,
    })
}

async fn find_track(cache: &LookupCache, yt: &InnerTube, video_id: &str) -> Option<Track> {
    let (meta_res, info_res) = tokio::join!(
        fetch_video_meta(yt.http(), cache, video_id),
        fetch_track_info(yt, cache, video_id)
    );
    let meta = meta_res.unwrap_or(VideoMeta::Restricted);
    if matches!(meta, VideoMeta::Missing) {
        return None;
    }
    let info = info_res.ok().flatten();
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
            title: info.title,
            artist,
            duration_sec: if info.duration_sec > 0 {
                Some(info.duration_sec)
            } else {
                None
            },
            art_track: Some(true),
            rank: None,
            rank_trend: None,
        });
    }

    found_title.map(|title| Track {
        video_id: video_id.to_string(),
        title,
        artist: found_author,
        duration_sec: None,
        art_track: found_art,
        rank: None,
        rank_trend: None,
    })
}

pub async fn find_songs_with_lyrics(
    db: &Database,
    cache: &Arc<LookupCache>,
    yt: &Arc<InnerTube>,
    limit: usize,
) -> AppResult<Vec<Track>> {
    let video_ids = list_videos_with_lyrics(db, limit)?;
    let mut tracks = Vec::with_capacity(video_ids.len());
    for chunk in video_ids.chunks(TRACK_LOOKUPS_AT_ONCE) {
        let mut set = JoinSet::new();
        for (idx, id) in chunk.iter().enumerate() {
            let cache_c = Arc::clone(cache);
            let yt_c = Arc::clone(yt);
            let vid = id.clone();
            set.spawn(async move { (idx, find_track(&cache_c, &yt_c, &vid).await) });
        }
        let mut ordered: Vec<Option<Track>> = vec![None; chunk.len()];
        while let Some(res) = set.join_next().await {
            if let Ok((idx, track)) = res {
                ordered[idx] = track;
            }
        }
        tracks.extend(ordered.into_iter().flatten());
    }
    Ok(tracks)
}
