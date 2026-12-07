use crate::error::{AppError, AppResult};
use crate::innertube::{
    continuation_token_from_items, find_all, find_first, ClientKind, InnerTube,
};
use crate::models::{
    is_music_id, CollectionKind, EditablePlaylist, LibraryPlaylist, MoveTarget, MusicCollection,
    MusicLink, MusicLinkKind, PlaylistPrivacy, Track, LIKED_PLAYLIST_ID,
    MAX_PLAYLIST_DESCRIPTION_LENGTH, MAX_PLAYLIST_NAME_LENGTH,
};
use crate::music::{normalize_artist_browse_id, normalize_playlist_id, MusicService};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

const DEFAULT_NAME: &str = "새 플레이리스트";
const EDIT_FAILED: &str = "플레이리스트를 변경하지 못했습니다. 잠시 후 다시 시도해 주세요.";
const MAX_ROW_PAGES: usize = 20;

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
    music.yt().require_account()?;
    let playlist = music.fetch_playlist(LIKED_PLAYLIST_ID).await?;
    Ok(playlist.tracks.iter().map(|t| t.video_id.clone()).collect())
}

pub async fn set_liked(music: &MusicService, video_id: &str, liked: bool) -> AppResult<()> {
    music.yt().require_account()?;
    let endpoint = if liked {
        "/like/like"
    } else {
        "/like/removelike"
    };
    let (ok, _) = music
        .yt()
        .execute_status(
            ClientKind::YtMusic,
            endpoint,
            json!({ "target": { "videoId": video_id } }),
        )
        .await;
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
    music.yt().require_account()?;
    let endpoint = if disliked {
        "/like/dislike"
    } else {
        "/like/removelike"
    };
    let (ok, _) = music
        .yt()
        .execute_status(
            ClientKind::YtMusic,
            endpoint,
            json!({ "target": { "videoId": video_id } }),
        )
        .await;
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
    music.yt().require_account()?;
    let id = match kind {
        CollectionKind::Playlist => normalize_playlist_id(id),
        CollectionKind::Album => id,
    };
    let stored = music.fetch_save_target(kind, id).await?;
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
            ClientKind::YtMusic,
            endpoint,
            json!({ "target": { "playlistId": save_id } }),
        )
        .await;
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

    music.refresh_library();
    Ok(())
}

pub async fn send_feedback(music: &MusicService, token: &str) -> AppResult<()> {
    music.yt().require_account()?;
    let (ok, data) = music
        .yt()
        .execute_status(
            ClientKind::YtMusic,
            "/feedback",
            json!({ "feedbackTokens": [token] }),
        )
        .await;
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
    music.refresh_library();
    Ok(())
}

pub async fn set_subscribed(
    music: &MusicService,
    channel_id: &str,
    subscribed: bool,
) -> AppResult<()> {
    music.yt().require_account()?;
    let Some(channel_id) = normalize_artist_browse_id(channel_id) else {
        return Err(AppError::user(crate::error::BAD_REQUEST));
    };
    let endpoint = if subscribed {
        "/subscription/subscribe"
    } else {
        "/subscription/unsubscribe"
    };
    let (ok, _) = music
        .yt()
        .execute_status(
            ClientKind::YtMusic,
            endpoint,
            json!({ "channelIds": [channel_id] }),
        )
        .await;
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
    music.refresh_library();
    Ok(())
}

pub async fn fetch_editable_playlists(
    music: &MusicService,
    video_id: &str,
) -> AppResult<Vec<EditablePlaylist>> {
    music.yt().require_account()?;
    let data = music
        .yt()
        .execute(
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
    Ok(playlists)
}

async fn edit_playlist(
    music: &MusicService,
    playlist_id: &str,
    actions: Value,
) -> bool {
    let playlist_id = normalize_playlist_id(playlist_id);
    let (ok, data) = music
        .yt()
        .execute_status(
            ClientKind::Web,
            "/browse/edit_playlist",
            json!({ "playlistId": playlist_id, "actions": actions }),
        )
        .await;
    let done = ok && data.get("status").and_then(Value::as_str) == Some("STATUS_SUCCEEDED");
    if !done {
        music.forget_playlist(playlist_id);
        music.forget_library();
    }
    done
}

fn find_playlist_video_continuation(data: &Value) -> Option<String> {
    // Page 1: continuation sits strictly inside `playlistVideoListRenderer.contents`.
    if let Some(items) = data
        .get("contents")
        .and_then(|c| find_first(c, "playlistVideoListRenderer"))
        .and_then(|list| list.get("contents"))
        .and_then(Value::as_array)
    {
        if let Some(tok) = continuation_token_from_items(items) {
            return Some(tok);
        }
    }

    // Continuation pages: `onResponseReceivedActions` / `onResponseReceivedEndpoints`.
    for key in ["onResponseReceivedActions", "onResponseReceivedEndpoints"] {
        if let Some(actions) = data.get(key).and_then(Value::as_array) {
            for action in actions {
                if let Some(items) = action
                    .pointer("/appendContinuationItemsAction/continuationItems")
                    .and_then(Value::as_array)
                {
                    if let Some(tok) = continuation_token_from_items(items) {
                        return Some(tok);
                    }
                }
            }
        }
    }
    None
}

async fn find_rows(
    yt: &InnerTube,
    playlist_id: &str,
    video_ids: &[&str],
) -> AppResult<HashMap<String, String>> {
    let targets: HashSet<&str> = video_ids.iter().copied().collect();
    let mut rows: HashMap<String, String> = HashMap::with_capacity(targets.len());
    let browse_id = format!("VL{}", normalize_playlist_id(playlist_id));
    let mut data = yt
        .execute(ClientKind::Web, "/browse", json!({ "browseId": browse_id }))
        .await?;

    for page_idx in 0..MAX_ROW_PAGES {
        let mut videos = Vec::new();
        find_all(&data, "playlistVideoRenderer", &mut videos);
        for v in videos {
            let vid = v.get("videoId").and_then(Value::as_str);
            let set_id = v.get("setVideoId").and_then(Value::as_str);
            if let (Some(vid), Some(set_id)) = (vid, set_id) {
                if !set_id.is_empty() && targets.contains(vid) && !rows.contains_key(vid) {
                    rows.insert(vid.to_string(), set_id.to_string());
                }
            }
        }
        if rows.len() == targets.len() || page_idx + 1 >= MAX_ROW_PAGES {
            break;
        }
        let Some(token) = find_playlist_video_continuation(&data) else {
            break;
        };
        data = yt
            .execute(ClientKind::Web, "/browse", json!({ "continuation": token }))
            .await?;
    }
    Ok(rows)
}

pub async fn create_playlist<S: serde::Serialize>(
    music: &MusicService,
    name: &str,
    video_ids: &[S],
    privacy: PlaylistPrivacy,
    description: &str,
) -> AppResult<EditablePlaylist> {
    music.yt().require_account()?;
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
        .execute_status(ClientKind::Web, "/playlist/create", payload)
        .await;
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
    music.refresh_library();
    Ok(EditablePlaylist { id, title })
}

pub async fn update_playlist(
    music: &MusicService,
    playlist_id: &str,
    name: Option<&str>,
    description: Option<&str>,
    privacy: Option<PlaylistPrivacy>,
) -> AppResult<()> {
    music.yt().require_account()?;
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
    if actions.is_empty() {
        return Ok(());
    }

    let done = edit_playlist(music, playlist_id, Value::Array(actions)).await;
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
    music.yt().require_account()?;
    let playlist_id = normalize_playlist_id(playlist_id);
    let (ok, _) = music
        .yt()
        .execute_status(
            ClientKind::Web,
            "/playlist/delete",
            json!({ "playlistId": playlist_id }),
        )
        .await;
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
    music.yt().require_account()?;
    let dedupe = if allow_duplicate {
        "DEDUPE_OPTION_SKIP"
    } else {
        "DEDUPE_OPTION_CHECK"
    };
    let done = edit_playlist(
        music,
        playlist_id,
        json!([{
            "action": "ACTION_ADD_VIDEO",
            "addedVideoId": video_id,
            "dedupeOption": dedupe
        }]),
    )
    .await;
    if !done {
        return Err(AppError::user(
            "곡을 담지 못했습니다. 이미 담긴 곡일 수 있습니다.",
        ));
    }
    music.forget_playlist(playlist_id);
    music.refresh_library();
    Ok(())
}

pub async fn remove_from_playlist(
    music: &MusicService,
    playlist_id: &str,
    video_id: &str,
) -> AppResult<()> {
    music.yt().require_account()?;
    let done = edit_playlist(
        music,
        playlist_id,
        json!([{
            "action": "ACTION_REMOVE_VIDEO_BY_VIDEO_ID",
            "removedVideoId": video_id
        }]),
    )
    .await;
    if !done {
        return Err(AppError::user(EDIT_FAILED));
    }
    music.patch_playlist(playlist_id, |pl| without_track(pl, video_id));
    music.refresh_library();
    Ok(())
}

fn move_tracks_in_place(tracks: &mut Vec<Track>, video_id: &str, target: &MoveTarget) {
    let anchor_id = match target {
        MoveTarget::After { after } => after.as_str(),
        MoveTarget::Before { before } => before.as_str(),
    };
    if video_id == anchor_id {
        return;
    }
    let Some(first_pos) = tracks.iter().position(|t| t.video_id == video_id) else {
        return;
    };
    if !tracks.iter().any(|t| t.video_id == anchor_id) {
        return;
    }
    let track = tracks.remove(first_pos);
    tracks.retain(|t| t.video_id != video_id);
    let Some(anchor) = tracks.iter().position(|t| t.video_id == anchor_id) else {
        return;
    };
    let insert_at = match target {
        MoveTarget::After { .. } => anchor + 1,
        MoveTarget::Before { .. } => anchor,
    };
    tracks.insert(insert_at, track);
}

#[cfg(test)]
fn moved_to(tracks: &[Track], video_id: &str, target: &MoveTarget) -> Vec<Track> {
    let mut out = tracks.to_vec();
    move_tracks_in_place(&mut out, video_id, target);
    out
}

pub async fn move_playlist_track(
    music: &MusicService,
    playlist_id: &str,
    video_id: &str,
    target: &MoveTarget,
) -> AppResult<()> {
    music.yt().require_account()?;
    let neighbor = match target {
        MoveTarget::After { after } => after.as_str(),
        MoveTarget::Before { before } => before.as_str(),
    };
    let rows = find_rows(music.yt(), playlist_id, &[video_id, neighbor]).await?;
    let Some(moved) = rows.get(video_id) else {
        return Err(AppError::user("플레이리스트에서 곡을 찾을 수 없습니다."));
    };
    let Some(anchor) = rows.get(neighbor) else {
        return Err(AppError::user("플레이리스트에서 곡을 찾을 수 없습니다."));
    };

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

    let done = edit_playlist(music, playlist_id, json!([action])).await;
    if !done {
        return Err(AppError::user(EDIT_FAILED));
    }

    music.patch_playlist(playlist_id, |pl| {
        move_tracks_in_place(&mut pl.tracks, video_id, target);
    });
    music.refresh_library();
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
        assert_eq!(
            find_playlist_video_continuation(&page1).as_deref(),
            Some("PLAYLIST_PAGE_2")
        );

        // Continuation page: token lives inside onResponseReceivedActions -> appendContinuationItemsAction
        let page2 = json!({
            "onResponseReceivedActions": [{
                "appendContinuationItemsAction": {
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
            find_playlist_video_continuation(&page2).as_deref(),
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
                    "continuationItems": [
                        { "playlistVideoRenderer": { "videoId": "ccccccccccc", "setVideoId": "s3" } }
                    ]
                }
            }]
        });
        assert_eq!(find_playlist_video_continuation(&final_page), None);
    }

    #[tokio::test]
    #[ignore = "live network check against user account playlist"]
    async fn live_find_rows_extracts_set_video_ids() {
        let appdata = std::env::var("APPDATA").expect("APPDATA");
        let data_dir = std::path::PathBuf::from(appdata).join("MeloDesk");
        let account = crate::account::AccountManager::new(data_dir);
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .unwrap();
        let yt = std::sync::Arc::new(crate::innertube::InnerTube::new(http, account));
        let music = crate::music::MusicService::new(yt.clone());
        let lib = music.fetch_library().await.expect("fetch_library");
        let editable = lib
            .playlists
            .iter()
            .find(|p| p.editable)
            .expect("at least one editable playlist");
        let pl = music.fetch_playlist(&editable.id).await.expect("fetch_playlist");
        assert!(pl.editable, "playlist should be editable");
        assert!(pl.tracks.len() >= 2, "need at least 2 tracks");
        let v0 = pl.tracks[0].video_id.as_str();
        let v1 = pl.tracks[1].video_id.as_str();
        let rows = find_rows(&yt, &editable.id, &[v0, v1]).await.expect("find_rows");
        assert!(rows.contains_key(v0), "missing setVideoId for {v0}: {rows:?}");
        assert!(rows.contains_key(v1), "missing setVideoId for {v1}: {rows:?}");

        // Also check a >100-track editable playlist if the account has one (continuation pages 2 & 3).
        for candidate in lib.playlists.iter().filter(|p| p.editable) {
            if let Ok(big) = music.fetch_playlist(&candidate.id).await {
                if big.tracks.len() > 210 {
                    let first = big.tracks[0].video_id.as_str();
                    let page2 = big.tracks[110].video_id.as_str();
                    let page3 = big.tracks[210].video_id.as_str();
                    let deep_rows = find_rows(&yt, &candidate.id, &[first, page2, page3])
                        .await
                        .expect("find_rows >200 tracks");
                    assert!(
                        deep_rows.contains_key(first)
                            && deep_rows.contains_key(page2)
                            && deep_rows.contains_key(page3),
                        "expected continuation setVideoIds for {first}, {page2}, {page3} in {}, got {deep_rows:?}",
                        candidate.id
                    );
                    break;
                }
            }
        }
    }
}
