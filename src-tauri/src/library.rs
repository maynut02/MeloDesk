use crate::error::{AppError, AppResult};
use crate::innertube::{
    continuation_token_from_items, find_first, ClientKind, InnerTube, SessionContext,
};
use crate::models::{
    is_continuation_token, is_music_id, CollectionKind, EditablePlaylist, LibraryPlaylist, MoveTarget, MusicCollection,
    MusicLink, MusicLinkKind, PlaylistPrivacy, Track, LIKED_PLAYLIST_ID,
    MAX_PLAYLIST_DESCRIPTION_LENGTH, MAX_PLAYLIST_NAME_LENGTH,
};
use crate::music::{normalize_artist_browse_id, normalize_playlist_id, MusicService};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

const DEFAULT_NAME: &str = "새 플레이리스트";
const EDIT_FAILED: &str = "플레이리스트를 변경하지 못했습니다. 잠시 후 다시 시도해 주세요.";
const ROW_UNKNOWN: &str = "플레이리스트에서 선택한 항목을 구별할 수 없습니다. 목록을 다시 열어 주세요.";

fn clean_name(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return DEFAULT_NAME.to_string();
    }
    trimmed.chars().take(MAX_PLAYLIST_NAME_LENGTH).collect()
}

fn clean_description(description: &str) -> String {
    description
        .trim()
        .chars()
        .take(MAX_PLAYLIST_DESCRIPTION_LENGTH)
        .collect()
}

fn without_track(playlist: &mut MusicCollection, video_id: &str) {
    playlist.tracks.retain(|t| t.video_id != video_id);
}

pub async fn fetch_liked_ids(music: &MusicService) -> AppResult<Vec<String>> {
    let session = music.yt().authenticated().await?;
    let playlist = music.fetch_playlist_for(&session, LIKED_PLAYLIST_ID).await?;
    Ok(playlist.tracks.iter().map(|t| t.video_id.clone()).collect())
}

pub async fn set_liked(music: &MusicService, video_id: &str, liked: bool) -> AppResult<()> {
    let session = music.yt().authenticated().await?;
    let endpoint = if liked {
        "/like/like"
    } else {
        "/like/removelike"
    };
    let (ok, _) = music
        .yt()
        .execute_status(
            &session,
            ClientKind::YtMusic,
            endpoint,
            json!({ "target": { "videoId": video_id } }),
        )
        .await?;
    let _current = music.yt().guard(&session)?;
    if !ok {
        return Err(AppError::user(
            "좋아요를 변경하지 못했습니다. 잠시 후 다시 시도해 주세요.",
        ));
    }
    if liked {
        music.forget_playlist(LIKED_PLAYLIST_ID);
    } else {
        music.yt().clear_next_cache();
        music.patch_playlist(LIKED_PLAYLIST_ID, |pl| without_track(pl, video_id));
    }
    Ok(())
}

pub async fn set_disliked(music: &MusicService, video_id: &str, disliked: bool) -> AppResult<()> {
    let session = music.yt().authenticated().await?;
    let endpoint = if disliked {
        "/like/dislike"
    } else {
        "/like/removelike"
    };
    let (ok, _) = music
        .yt()
        .execute_status(
            &session,
            ClientKind::YtMusic,
            endpoint,
            json!({ "target": { "videoId": video_id } }),
        )
        .await?;
    let _current = music.yt().guard(&session)?;
    if !ok {
        return Err(AppError::user(
            "싫어요를 변경하지 못했습니다. 잠시 후 다시 시도해 주세요.",
        ));
    }
    music.mark_edited();
    if disliked {
        music.patch_playlist(LIKED_PLAYLIST_ID, |pl| without_track(pl, video_id));
    }
    Ok(())
}

pub async fn set_saved(
    music: &MusicService,
    kind: CollectionKind,
    id: &str,
    saved: bool,
) -> AppResult<()> {
    let session = music.yt().authenticated().await?;
    let id = match kind {
        CollectionKind::Playlist => normalize_playlist_id(id),
        CollectionKind::Album => id,
    };
    let stored = music.fetch_save_target(&session, kind, id).await?;
    let Some(ref save_id) = stored.save_id else {
        return Err(AppError::user("보관함에 저장할 수 없는 항목입니다."));
    };
    let endpoint = if saved {
        "/like/like"
    } else {
        "/like/removelike"
    };
    let (ok, _) = music
        .yt()
        .execute_status(
            &session,
            ClientKind::YtMusic,
            endpoint,
            json!({ "target": { "playlistId": save_id } }),
        )
        .await?;
    let _current = music.yt().guard(&session)?;
    if !ok {
        music.forget_library();
        return Err(AppError::user(
            "보관함을 변경하지 못했습니다. 잠시 후 다시 시도해 주세요.",
        ));
    }

    music.patch_collection(kind, id, |col| {
        col.saved = Some(saved);
    });

    let subtitle = [
        stored.collection.artist.as_str(),
        stored.collection.subtitle.as_str(),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" · ");
    let title = stored.collection.title.clone();
    let thumbnail = stored.collection.thumbnail.clone();

    music.patch_library(|lib| {
        if kind == CollectionKind::Playlist {
            lib.playlists.retain(|p| p.id != id);
            if saved {
                let at = if lib
                    .playlists
                    .first()
                    .is_some_and(|p| p.id == LIKED_PLAYLIST_ID)
                {
                    1
                } else {
                    0
                };
                lib.playlists.insert(
                    at.min(lib.playlists.len()),
                    LibraryPlaylist {
                        kind: MusicLinkKind::Playlist,
                        id: id.to_string(),
                        title,
                        subtitle,
                        thumbnail,
                        editable: false,
                    },
                );
            }
        } else {
            lib.albums.retain(|a| a.id != id);
            if saved {
                lib.albums.insert(
                    0,
                    MusicLink {
                        kind: MusicLinkKind::Album,
                        id: id.to_string(),
                        title,
                        subtitle,
                        thumbnail,
                    },
                );
            }
        }
    });

    music.refresh_library(&session);
    Ok(())
}

pub async fn send_feedback(music: &MusicService, token: &str) -> AppResult<()> {
    let session = music.yt().authenticated().await?;
    let (ok, data) = music
        .yt()
        .execute_status(
            &session,
            ClientKind::YtMusic,
            "/feedback",
            json!({ "feedbackTokens": [token] }),
        )
        .await?;
    let _current = music.yt().guard(&session)?;
    let processed = data
        .get("feedbackResponses")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .any(|r| r.get("isProcessed").and_then(Value::as_bool) == Some(true))
        });
    if !ok || !processed {
        return Err(AppError::user(
            "변경하지 못했습니다. 잠시 후 다시 시도해 주세요.",
        ));
    }
    music.mark_edited();
    music.forget_shelves();
    music.refresh_library(&session);
    Ok(())
}

pub async fn set_subscribed(
    music: &MusicService,
    channel_id: &str,
    subscribed: bool,
) -> AppResult<()> {
    let Some(channel_id) = normalize_artist_browse_id(channel_id) else {
        music.yt().require_account()?;
        return Err(AppError::user(crate::error::BAD_REQUEST));
    };
    let session = music.yt().authenticated().await?;
    let endpoint = if subscribed {
        "/subscription/subscribe"
    } else {
        "/subscription/unsubscribe"
    };
    let (ok, _) = music
        .yt()
        .execute_status(
            &session,
            ClientKind::YtMusic,
            endpoint,
            json!({ "channelIds": [channel_id] }),
        )
        .await?;
    let _current = music.yt().guard(&session)?;
    if !ok {
        return Err(AppError::user(
            "구독 상태를 변경하지 못했습니다. 잠시 후 다시 시도해 주세요.",
        ));
    }
    music.patch_artist(channel_id, |artist| {
        artist.subscribed = Some(subscribed);
    });
    if !subscribed {
        music.patch_library(|lib| {
            lib.artists.retain(|a| a.id != channel_id);
        });
    }
    music.refresh_library(&session);
    Ok(())
}

pub async fn fetch_editable_playlists(
    music: &MusicService,
    video_id: &str,
) -> AppResult<Vec<EditablePlaylist>> {
    let session = music.yt().authenticated().await?;
    let data = music
        .yt()
        .execute_for(
            &session,
            ClientKind::YtMusic,
            "/playlist/get_add_to_playlist",
            json!({ "videoIds": [video_id] }),
        )
        .await?;

    let mut playlists = Vec::new();
    if let Some(contents) = data.get("contents").and_then(Value::as_array) {
        for content in contents {
            let Some(options) = content
                .get("addToPlaylistRenderer")
                .and_then(|r| r.get("playlists"))
                .and_then(Value::as_array)
            else {
                continue;
            };
            for option in options {
                let Some(renderer) = option.get("playlistAddToOptionRenderer") else {
                    continue;
                };
                let Some(id) = renderer.get("playlistId").and_then(Value::as_str) else {
                    continue;
                };
                let title = renderer
                    .get("title")
                    .and_then(|t| {
                        t.get("runs")
                            .and_then(Value::as_array)
                            .and_then(|r| r.first())
                            .and_then(|r| r.get("text"))
                            .and_then(Value::as_str)
                            .or_else(|| t.get("simpleText").and_then(Value::as_str))
                    });
                let Some(title) = title.filter(|s| !s.is_empty()) else {
                    continue;
                };
                if !is_music_id(id) || id == LIKED_PLAYLIST_ID {
                    continue;
                }
                playlists.push(EditablePlaylist {
                    id: id.to_string(),
                    title: title.to_string(),
                });
            }
        }
    }
    music.yt().guard(&session)?;
    Ok(playlists)
}

async fn edit_playlist(
    music: &MusicService,
    session: &SessionContext,
    playlist_id: &str,
    actions: Value,
) -> AppResult<bool> {
    let playlist_id = normalize_playlist_id(playlist_id);
    let (ok, data) = music
        .yt()
        .execute_status(
            session,
            ClientKind::Web,
            "/browse/edit_playlist",
            json!({ "playlistId": playlist_id, "actions": actions }),
        )
        .await?;
    let done = ok && data.get("status").and_then(Value::as_str) == Some("STATUS_SUCCEEDED");
    if !done {
        let _current = music.yt().guard(session)?;
        music.forget_playlist(playlist_id);
        music.forget_library();
    }
    Ok(done)
}

#[derive(Default)]
struct PlaylistRows {
    entries: HashMap<String, String>,
    // Once a cursor is followed, only accept an append for the original list.
    target: Option<String>,
}

fn playlist_video_items<'a>(data: &'a Value, rows: &mut PlaylistRows) -> Option<&'a [Value]> {
    let first = data.get("contents").and_then(|c| find_first(c, "playlistVideoListRenderer"));
    let mut lists = ["onResponseReceivedActions", "onResponseReceivedEndpoints"]
        .into_iter()
        .filter_map(|key| data.get(key)?.as_array())
        .flatten()
        .filter_map(|action| action.get("appendContinuationItemsAction"));
    match (rows.target.as_deref(), first, lists.next()) {
        (None, Some(list), None) => {
            rows.target = list.get("targetId").and_then(Value::as_str)
                .filter(|id| !id.trim().is_empty()).map(str::to_owned);
            Some(list.get("contents")?.as_array()?)
        }
        (Some(target), None, Some(append)) if lists.next().is_none()
            && append.get("targetId")?.as_str()? == target =>
        {
            Some(append.get("continuationItems")?.as_array()?)
        }
        _ => None,
    }
}

// Only needed when the Music response omitted an entry ID. A later page may
// contain another copy of a video already encountered on the first page.
fn collect_unique_rows(
    data: &Value,
    targets: &[&str],
    rows: &mut PlaylistRows,
) -> AppResult<Option<String>> {
    let invalid = || AppError::user(ROW_UNKNOWN);
    let items = playlist_video_items(data, rows).filter(|items| !items.is_empty()).ok_or_else(invalid)?;
    let mut next = None;
    for item in items {
        if item.get("continuationItemRenderer").is_some() {
            if next.is_some() || rows.target.is_none() {
                return Err(invalid());
            }
            next = Some(continuation_token_from_items(std::slice::from_ref(item)).ok_or_else(invalid)?);
            continue;
        }
        let video = item.get("playlistVideoRenderer").ok_or_else(invalid)?;
        let id = video["videoId"].as_str().filter(|id| !id.is_empty()).ok_or_else(invalid)?;
        if !targets.contains(&id) {
            continue;
        }
        let entry = video["setVideoId"].as_str().filter(|id| is_continuation_token(id))
            .ok_or_else(|| AppError::user(ROW_UNKNOWN))?;
        if rows.entries.insert(id.to_owned(), entry.to_owned()).is_some() {
            return Err(AppError::user(ROW_UNKNOWN));
        }
    }
    Ok(next)
}

#[cfg(test)]
fn find_playlist_video_continuation(data: &Value) -> Option<String> {
    collect_unique_rows(data, &[], &mut PlaylistRows::default()).ok().flatten()
}

async fn find_rows(
    yt: &InnerTube,
    session: &SessionContext,
    playlist_id: &str,
    video_ids: &[&str],
) -> AppResult<HashMap<String, String>> {
    let mut rows = PlaylistRows::default();
    if video_ids.is_empty() {
        return Ok(rows.entries);
    }
    let browse_id = format!("VL{}", normalize_playlist_id(playlist_id));
    let mut data = yt
        .execute_for(session, ClientKind::Web, "/browse", json!({ "browseId": browse_id }))
        .await?;

    let mut visited = HashSet::new();
    while let Some(token) = collect_unique_rows(&data, video_ids, &mut rows)? {
        if !is_continuation_token(&token) || !visited.insert(token.clone()) {
            return Err(AppError::user(ROW_UNKNOWN));
        }
        data = yt
            .execute_for(session, ClientKind::Web, "/browse", json!({ "continuation": token }))
            .await?;
    }
    if video_ids.iter().any(|id| !rows.entries.contains_key(*id)) {
        return Err(AppError::user(ROW_UNKNOWN));
    }
    Ok(rows.entries)
}

pub async fn create_playlist<S: serde::Serialize>(
    music: &MusicService,
    name: &str,
    video_ids: &[S],
    privacy: PlaylistPrivacy,
    description: &str,
) -> AppResult<EditablePlaylist> {
    let session = music.yt().authenticated().await?;
    let title = clean_name(name);
    let desc = clean_description(description);
    let mut payload = json!({
        "title": title,
        "videoIds": video_ids,
        "privacyStatus": privacy.as_innertube()
    });
    if !desc.is_empty() {
        payload["description"] = Value::String(desc);
    }
    let (ok, data) = music
        .yt()
        .execute_status(&session, ClientKind::Web, "/playlist/create", payload)
        .await?;
    let _current = music.yt().guard(&session)?;
    let id = if ok {
        data.get("playlistId")
            .and_then(Value::as_str)
            .filter(|s| is_music_id(s))
            .map(str::to_string)
    } else {
        None
    };

    let Some(id) = id else {
        music.forget_library();
        return Err(AppError::user(
            "플레이리스트를 만들지 못했습니다. 잠시 후 다시 시도해 주세요.",
        ));
    };

    music.add_library_playlist(id.clone(), title.clone());
    music.refresh_library(&session);
    Ok(EditablePlaylist { id, title })
}

pub async fn update_playlist(
    music: &MusicService,
    playlist_id: &str,
    name: Option<&str>,
    description: Option<&str>,
    privacy: Option<PlaylistPrivacy>,
) -> AppResult<()> {
    if name.is_none() && description.is_none() && privacy.is_none() {
        return music.yt().require_account();
    }
    let session = music.yt().authenticated().await?;
    let playlist_id = normalize_playlist_id(playlist_id);
    let mut actions: Vec<Value> = Vec::new();
    let cleaned_title = name.map(clean_name);
    let cleaned_desc = description.map(clean_description);

    if let Some(ref title) = cleaned_title {
        actions.push(json!({
            "action": "ACTION_SET_PLAYLIST_NAME",
            "playlistName": title
        }));
    }
    if let Some(ref desc) = cleaned_desc {
        actions.push(json!({
            "action": "ACTION_SET_PLAYLIST_DESCRIPTION",
            "playlistDescription": desc
        }));
    }
    if let Some(priv_val) = privacy {
        actions.push(json!({
            "action": "ACTION_SET_PLAYLIST_PRIVACY",
            "playlistPrivacy": priv_val.as_innertube()
        }));
    }

    let done = edit_playlist(music, &session, playlist_id, Value::Array(actions)).await?;
    let _current = music.yt().guard(&session)?;
    if !done {
        return Err(AppError::user(EDIT_FAILED));
    }

    music.patch_playlist(playlist_id, |pl| {
        if let Some(ref t) = cleaned_title {
            pl.title = t.clone();
        }
        if let Some(d) = cleaned_desc {
            pl.description = d;
        }
        if let Some(p) = privacy {
            pl.privacy = Some(p);
        }
    });

    if let Some(title) = cleaned_title {
        music.patch_library(|lib| {
            for pl in &mut lib.playlists {
                if pl.id == playlist_id {
                    pl.title = title.clone();
                }
            }
        });
        music.forget_shelves();
    }
    Ok(())
}

pub async fn delete_playlist(music: &MusicService, playlist_id: &str) -> AppResult<()> {
    let session = music.yt().authenticated().await?;
    let playlist_id = normalize_playlist_id(playlist_id);
    let (ok, _) = music
        .yt()
        .execute_status(
            &session,
            ClientKind::Web,
            "/playlist/delete",
            json!({ "playlistId": playlist_id }),
        )
        .await?;
    let _current = music.yt().guard(&session)?;
    if !ok {
        return Err(AppError::user(
            "플레이리스트를 삭제하지 못했습니다. 잠시 후 다시 시도해 주세요.",
        ));
    }
    music.forget_playlist(playlist_id);
    music.forget_shelves();
    music.patch_library(|lib| {
        lib.playlists.retain(|p| p.id != playlist_id);
    });
    Ok(())
}

pub async fn add_to_playlist(
    music: &MusicService,
    playlist_id: &str,
    video_id: &str,
    allow_duplicate: bool,
) -> AppResult<()> {
    let session = music.yt().authenticated().await?;
    let dedupe = if allow_duplicate {
        "DEDUPE_OPTION_SKIP"
    } else {
        "DEDUPE_OPTION_CHECK"
    };
    let done = edit_playlist(
        music,
        &session,
        playlist_id,
        json!([{
            "action": "ACTION_ADD_VIDEO",
            "addedVideoId": video_id,
            "dedupeOption": dedupe
        }]),
    )
    .await?;
    let _current = music.yt().guard(&session)?;
    if !done {
        return Err(AppError::user(
            "곡을 담지 못했습니다. 이미 담긴 곡일 수 있습니다.",
        ));
    }
    music.forget_playlist(playlist_id);
    music.refresh_library(&session);
    Ok(())
}

fn entry_position(tracks: &[Track], video: &str, entry: Option<&str>) -> Option<usize> {
    let mut matches = tracks.iter().enumerate().filter(|(_, track)| {
        track.video_id == video && entry.is_none_or(|id| track.set_video_id.as_deref() == Some(id))
    });
    let (position, _) = matches.next()?;
    matches.next().is_none().then_some(position)
}

// A continuation token belongs to the old order. Do not resume from it after an edit.
fn patch_tracks(
    music: &MusicService,
    session: &Arc<SessionContext>,
    playlist_id: &str,
    edit: impl FnOnce(&mut Vec<Track>) -> Option<()>,
) {
    let mut invalidate = false;
    music.patch_playlist(playlist_id, |pl| {
        invalidate = pl.playlist_progress.is_some() || edit(&mut pl.tracks).is_none();
    });
    if invalidate {
        music.forget_playlist(playlist_id);
    }
    music.refresh_library(session);
}

pub async fn remove_from_playlist(
    music: &MusicService,
    playlist_id: &str,
    video_id: &str,
    entry: Option<&str>,
) -> AppResult<()> {
    let session = music.yt().authenticated().await?;
    let set_id = match entry {
        Some(id) => id.to_owned(),
        None => find_rows(music.yt(), &session, playlist_id, &[video_id]).await?
            .remove(video_id).ok_or_else(|| AppError::user(ROW_UNKNOWN))?,
    };
    let done = edit_playlist(
        music,
        &session,
        playlist_id,
        json!([{
            "action": "ACTION_REMOVE_VIDEO",
            "setVideoId": set_id,
            "removedVideoId": video_id
        }]),
    )
    .await?;
    let _current = music.yt().guard(&session)?;
    if !done {
        return Err(AppError::user(EDIT_FAILED));
    }
    patch_tracks(music, &session, playlist_id, |tracks| {
        let position = entry_position(tracks, video_id, entry)?;
        tracks.remove(position);
        Some(())
    });
    Ok(())
}

fn move_tracks_in_place(
    tracks: &mut Vec<Track>,
    video_id: &str,
    target: &MoveTarget,
    entry: Option<&str>,
    anchor_entry: Option<&str>,
) -> Option<()> {
    let anchor_id = match target {
        MoveTarget::After { after } => after.as_str(),
        MoveTarget::Before { before } => before.as_str(),
    };
    let from = entry_position(tracks, video_id, entry)?;
    let anchor = entry_position(tracks, anchor_id, anchor_entry)?;
    if from == anchor {
        return None;
    }
    let track = tracks.remove(from);
    let anchor = anchor - usize::from(from < anchor);
    let insert_at = match target {
        MoveTarget::After { .. } => anchor + 1,
        MoveTarget::Before { .. } => anchor,
    };
    tracks.insert(insert_at, track);
    Some(())
}

#[cfg(test)]
fn moved_to(tracks: &[Track], video_id: &str, target: &MoveTarget) -> Vec<Track> {
    let mut out = tracks.to_vec();
    move_tracks_in_place(&mut out, video_id, target, None, None);
    out
}

pub async fn move_playlist_track(
    music: &MusicService,
    playlist_id: &str,
    video_id: &str,
    target: &MoveTarget,
    entry: Option<&str>,
    anchor_entry: Option<&str>,
) -> AppResult<()> {
    let session = music.yt().authenticated().await?;
    let neighbor = match target {
        MoveTarget::After { after } => after.as_str(),
        MoveTarget::Before { before } => before.as_str(),
    };
    let mut missing = Vec::new();
    if entry.is_none() {
        missing.push(video_id);
    }
    if anchor_entry.is_none() {
        missing.push(neighbor);
    }
    let rows = find_rows(music.yt(), &session, playlist_id, &missing).await?;
    let moved = entry.or_else(|| rows.get(video_id).map(String::as_str))
        .ok_or_else(|| AppError::user(ROW_UNKNOWN))?;
    let anchor = anchor_entry.or_else(|| rows.get(neighbor).map(String::as_str))
        .ok_or_else(|| AppError::user(ROW_UNKNOWN))?;
    if moved == anchor {
        return Err(AppError::user(ROW_UNKNOWN));
    }

    let action = match target {
        MoveTarget::After { .. } => json!({
            "action": "ACTION_MOVE_VIDEO_AFTER",
            "setVideoId": moved,
            "movedSetVideoIdPredecessor": anchor
        }),
        MoveTarget::Before { .. } => json!({
            "action": "ACTION_MOVE_VIDEO_BEFORE",
            "setVideoId": moved,
            "movedSetVideoIdSuccessor": anchor
        }),
    };

    let done = edit_playlist(music, &session, playlist_id, json!([action])).await?;
    let _current = music.yt().guard(&session)?;
    if !done {
        return Err(AppError::user(EDIT_FAILED));
    }

    patch_tracks(music, &session, playlist_id, |tracks| {
        move_tracks_in_place(tracks, video_id, target, entry, anchor_entry)
    });
    Ok(())
}

#[cfg(test)]
pub(crate) mod prop_bridge {
    use super::*;

    pub(crate) fn moved_to(tracks: &[Track], video_id: &str, target: &MoveTarget) -> Vec<Track> {
        super::moved_to(tracks, video_id, target)
    }
    pub(crate) fn find_playlist_video_continuation(data: &Value) -> Option<String> {
        super::find_playlist_video_continuation(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str) -> Track {
        Track {
            video_id: id.to_string(),
            set_video_id: None,
            title: format!("Title {id}"),
            artist: "Artist".to_string(),
            duration_sec: Some(180),
            art_track: Some(true),
            rank: None,
            rank_trend: None,
            plays: None,
        }
    }

    #[test]
    fn moving_one_duplicate_preserves_the_other() {
        let first = Track { set_video_id: Some("one".into()), ..track("a") };
        let second = Track { set_video_id: Some("two".into()), ..track("a") };
        let mut tracks = vec![first.clone(), track("b"), second.clone(), track("c")];
        assert_eq!(entry_position(&tracks, "a", None), None);
        assert_eq!(entry_position(&tracks, "a", Some("two")), Some(2));
        move_tracks_in_place(&mut tracks, "a", &MoveTarget::After { after: "c".into() }, Some("one"), None).unwrap();
        assert_eq!(tracks, vec![track("b"), second.clone(), track("c"), first.clone()]);
        move_tracks_in_place(&mut tracks, "a", &MoveTarget::After { after: "a".into() }, Some("two"), Some("one")).unwrap();
        assert_eq!(tracks, vec![track("b"), track("c"), first, second]);
    }

    #[test]
    fn fallback_refuses_duplicates_even_on_later_pages() {
        let mut rows = PlaylistRows::default();
        let page = |id| json!({"contents":{"playlistVideoListRenderer":{"targetId":"list","contents":[
            {"playlistVideoRenderer": {"videoId": "a", "setVideoId": id}},
            {"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":"p2"}}}}
        ]}}});
        let next = json!({"onResponseReceivedEndpoints":[{"appendContinuationItemsAction":{
            "targetId":"list", "continuationItems":[
                {"playlistVideoRenderer": {"videoId": "a", "setVideoId": "second"}}
            ]
        }}]});
        collect_unique_rows(&page("first"), &["a"], &mut rows).unwrap();
        assert_eq!(rows.entries["a"], "first");
        assert!(collect_unique_rows(&next, &["a"], &mut rows).is_err());
        assert!(collect_unique_rows(&page(""), &["a"], &mut PlaylistRows::default()).is_err());
    }

    #[test]
    fn fallback_rejects_continuation_for_another_list() {
        let first = json!({"contents":{"playlistVideoListRenderer":{
            "targetId":"playlist",
            "contents":[
                {"playlistVideoRenderer":{"videoId":"a","setVideoId":"first"}},
                {"continuationItemRenderer":{"continuationEndpoint":{"continuationCommand":{"token":"p2"}}}}
            ]
        }}});
        let last = |target| json!({"onResponseReceivedActions":[{"appendContinuationItemsAction":{
            "targetId": target,
            "continuationItems":[{"playlistVideoRenderer":{"videoId":"b","setVideoId":"second"}}]
        }}]});
        let mut rows = PlaylistRows::default();
        assert_eq!(collect_unique_rows(&first, &["a"], &mut rows).unwrap().as_deref(), Some("p2"));
        assert!(collect_unique_rows(&last("other"), &["a"], &mut rows).is_err());
        assert!(collect_unique_rows(&first, &["b"], &mut rows).is_err());
        let mut unlabelled = last("playlist");
        unlabelled["onResponseReceivedActions"][0]["appendContinuationItemsAction"]["targetId"] = Value::Null;
        assert!(collect_unique_rows(&unlabelled, &["a"], &mut rows).is_err());
        assert_eq!(collect_unique_rows(&last("playlist"), &["a"], &mut rows).unwrap(), None);
        let mut unknown = first;
        unknown["contents"]["playlistVideoListRenderer"]["targetId"] = Value::Null;
        assert!(collect_unique_rows(&unknown, &["a"], &mut PlaylistRows::default()).is_err());
    }

    #[test]
    fn fallback_rejects_unrecognized_pages_and_broken_cursors() {
        let mut rows = PlaylistRows {
            entries: HashMap::from([("a".to_owned(), "first".to_owned())]),
            target: Some("list".into()),
        };
        // We already found one copy. A successful HTTP response is not proof
        // that the remaining playlist was returned in full.
        assert!(collect_unique_rows(&json!({}), &["a"], &mut rows).is_err());
        let invalid = json!({"onResponseReceivedActions":[{"appendContinuationItemsAction":{
            "targetId": "list",
            "continuationItems": [
                {"playlistVideoRenderer":{"videoId":"b","setVideoId":"other"}},
                {"continuationItemRenderer":{"continuationEndpoint":{}}}
            ]
        }}]});
        assert!(collect_unique_rows(&invalid, &["a"], &mut rows).is_err());
        let with_sidebar = json!({
            "contents":{"playlistVideoListRenderer":{"contents":[
                {"playlistVideoRenderer":{"videoId":"b","setVideoId":"second"}}
            ]}},
            "sidebar":{"playlistVideoRenderer":{"videoId":"a","setVideoId":"unrelated"}}
        });
        let mut found = PlaylistRows::default();
        collect_unique_rows(&with_sidebar, &["a", "b"], &mut found).unwrap();
        assert_eq!(found.entries.len(), 1);
        assert_eq!(found.entries["b"], "second");
    }

    #[test]
    fn moved_to_reorders_after_and_before_anchor() {
        let initial = vec![track("a"), track("b"), track("c"), track("d")];

        let after_c = moved_to(&initial, "a", &MoveTarget::After { after: "c".to_string() });
        let ids: Vec<&str> = after_c.iter().map(|t| t.video_id.as_str()).collect();
        assert_eq!(ids, vec!["b", "c", "a", "d"]);

        let before_a = moved_to(&initial, "d", &MoveTarget::Before { before: "a".to_string() });
        let ids: Vec<&str> = before_a.iter().map(|t| t.video_id.as_str()).collect();
        assert_eq!(ids, vec!["d", "a", "b", "c"]);

        // Missing video or anchor preserves original order.
        let unchanged = moved_to(&initial, "x", &MoveTarget::After { after: "b".to_string() });
        assert_eq!(unchanged, initial);
    }

    #[test]
    fn find_playlist_video_continuation_ignores_unrelated_continuations() {
        // Page 1: unrelated sidebar/comment continuation appears before playlistVideoListRenderer
        let page1 = json!({
            "sidebar": {
                "continuationItemRenderer": {
                    "continuationEndpoint": {
                        "continuationCommand": { "token": "WRONG_SIDEBAR_TOKEN" }
                    }
                }
            },
            "contents": {
                "twoColumnBrowseResultsRenderer": {
                    "tabs": [{
                        "tabRenderer": {
                            "content": {
                                "playlistVideoListRenderer": {
                                    "targetId": "list",
                                    "contents": [
                                        { "playlistVideoRenderer": { "videoId": "aaaaaaaaaaa", "setVideoId": "s1" } },
                                        {
                                            "continuationItemRenderer": {
                                                "continuationEndpoint": {
                                                    "continuationCommand": { "token": "PLAYLIST_PAGE_2" }
                                                }
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    }]
                }
            }
        });
        let mut rows = PlaylistRows::default();
        assert_eq!(
            collect_unique_rows(&page1, &[], &mut rows).unwrap().as_deref(),
            Some("PLAYLIST_PAGE_2")
        );

        // Continuation page: token lives inside onResponseReceivedActions -> appendContinuationItemsAction
        let page2 = json!({
            "onResponseReceivedActions": [{
                "appendContinuationItemsAction": {
                    "targetId": "list",
                    "continuationItems": [
                        { "playlistVideoRenderer": { "videoId": "bbbbbbbbbbb", "setVideoId": "s2" } },
                        {
                            "continuationItemRenderer": {
                                "continuationEndpoint": {
                                    "continuationCommand": { "token": "PLAYLIST_PAGE_3" }
                                }
                            }
                        }
                    ]
                }
            }]
        });
        assert_eq!(
            collect_unique_rows(&page2, &[], &mut rows).unwrap().as_deref(),
            Some("PLAYLIST_PAGE_3")
        );

        // Continuation wrapped in commandExecutorCommand.commands (real YouTube WEB >100-track playlist shape)
        let page_cmd_exec = json!({
            "contents": {
                "twoColumnBrowseResultsRenderer": {
                    "tabs": [{
                        "tabRenderer": {
                            "content": {
                                "playlistVideoListRenderer": {
                                    "targetId": "list",
                                    "contents": [
                                        { "playlistVideoRenderer": { "videoId": "ddddddddddd", "setVideoId": "s4" } },
                                        {
                                            "continuationItemRenderer": {
                                                "continuationEndpoint": {
                                                    "commandExecutorCommand": {
                                                        "commands": [
                                                            { "playlistVotingRefreshPopupCommand": {} },
                                                            { "continuationCommand": { "token": "CMD_EXEC_PAGE_2" } }
                                                        ]
                                                    }
                                                }
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    }]
                }
            },
            "otherShelf": {
                "continuationItemRenderer": {
                    "continuationEndpoint": {
                        "continuationCommand": { "token": "WRONG_OTHER_SHELF" }
                    }
                }
            }
        });
        assert_eq!(
            find_playlist_video_continuation(&page_cmd_exec).as_deref(),
            Some("CMD_EXEC_PAGE_2")
        );

        // Final page without continuation returns None even if unrelated continuation exists elsewhere
        let final_page = json!({
            "unrelated": {
                "continuationItemRenderer": {
                    "continuationEndpoint": {
                        "continuationCommand": { "token": "IGNORED" }
                    }
                }
            },
            "onResponseReceivedActions": [{
                "appendContinuationItemsAction": {
                    "targetId": "list",
                    "continuationItems": [
                        { "playlistVideoRenderer": { "videoId": "ccccccccccc", "setVideoId": "s3" } }
                    ]
                }
            }]
        });
        assert_eq!(collect_unique_rows(&final_page, &[], &mut rows).unwrap(), None);
    }

    #[tokio::test]
    #[ignore = "live network check against user account playlist"]
    async fn live_find_rows_extracts_set_video_ids() {
        let music = crate::music::live_read_only_service();
        let yt = music.yt();
        let lib = music.fetch_library().await.expect("fetch_library");
        let session = yt.authenticated().await.expect("authenticated");
        let mut largest = None;
        for candidate in lib.playlists.iter().filter(|p| p.editable) {
            let first = music.playlist_page(&candidate.id, crate::music::PlaylistLoad::First)
                .await.expect("first playlist page");
            let next = music.playlist_page(&candidate.id, crate::music::PlaylistLoad::Next(first.tracks.len()))
                .await.expect("next playlist page");
            let all = music.fetch_playlist(&candidate.id).await.expect("all playlist pages");
            assert!(all.editable);
            assert!(next.tracks.starts_with(&first.tracks));
            assert!(all.tracks.starts_with(&next.tracks));
            if all.tracks.len() > first.tracks.len() {
                assert!(next.tracks.len() > first.tracks.len(), "next page did not advance");
            }
            if largest.as_ref().is_none_or(|p: &Arc<MusicCollection>| p.tracks.len() < all.tracks.len()) {
                largest = Some(all);
            }
        }
        let playlist = largest.expect("at least one editable playlist");
        eprintln!("Largest editable playlist: {} tracks", playlist.tracks.len());
        let mut counts = HashMap::new();
        for track in &playlist.tracks {
            *counts.entry(track.video_id.as_str()).or_insert(0usize) += 1;
        }
        // The fallback intentionally refuses ambiguous videos, including on later pages.
        let mut targets = Vec::new();
        for start in [0, 110, 210] {
            if let Some(track) = playlist.tracks.iter().skip(start).find(|t| {
                counts[t.video_id.as_str()] == 1 && !targets.contains(&t.video_id.as_str())
            }) {
                targets.push(track.video_id.as_str());
            }
        }
        assert!(!targets.is_empty(), "need a uniquely identifiable track");
        let rows = find_rows(yt, &session, &playlist.id, &targets).await.expect("find_rows");
        assert!(targets.iter().all(|id| rows.contains_key(*id)));
    }
}
