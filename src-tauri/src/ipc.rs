use crate::account::AccountManager;
use crate::ai_translate::{
    AiConfigSummary, AiProvider, AiTranslateManager, AiTranslationOptions, SaveAiProviderInput,
    TestAiProviderInput, TestAiProviderResult, TranslateLyricsInput, TranslateLyricsResult,
};
use crate::audio::eq::{clamp_eq_band_db, EQ_BAND_COUNT};
use crate::audio::{AirPlayState, NativeAudioEngine, MAX_AIRPLAY_LATENCY_MS, MIN_AIRPLAY_LATENCY_MS};
use crate::background::{self, Transport};
use crate::cache::LookupCache;
use crate::db::Database;
use crate::error::{
    AppError, AppResult, BAD_REQUEST, LRCLIB_DOWN, LYRICS_SEARCH_DOWN, MUSIC_LYRICS_DOWN,
};
use crate::innertube::InnerTube;
use crate::library;
use crate::lrclib::fetch_lrclib_lyrics;
use crate::lyrics::{parse_manual_lyrics, MAX_SHIFT_MS};
use crate::lyrics_providers::{
    fetch_netease_lyrics, fetch_qqmusic_lyrics, is_valid_qq_song_mid, search_lyrics_all,
};
use crate::lyrics_store::{
    delete_lyrics, read_lyrics, read_lyrics_history, restore_lyrics, save_lyrics,
    save_translations_or_seed, shift_saved_lyrics, LyricsSnapshot, RestoreLyricsResult,
    SaveTranslationsResult, ShiftLyricsResult,
};
use crate::models::{
    is_browse_params, is_continuation_token, is_feedback_token, is_music_id, is_video_id,
    AccountStatus, AudioQuality, CollectionKind, EditablePlaylist, HistorySection, LrclibSearch,
    LyricLine, Lyrics, LyricsCandidate, LyricsHistoryEntry, LyricsProviderFilter,
    LyricsSearchRequest, LyricsSource, MoveTarget, MusicArtist, MusicBrowse, MusicCollection,
    MusicHome, MusicLibrary, MusicSearch, MusicShelf, PlayerKey, PlayerState, PlaylistPrivacy,
    SaveLyricsRequest, SaveLyricsResult, SearchSuggestions, Song, SongPreview, SongSearchPage,
    Track, TrackMenuInfo, MAX_PLAYLIST_DESCRIPTION_LENGTH, MAX_PLAYLIST_NAME_LENGTH,
    MAX_QUERY_LENGTH,
};
use crate::music::MusicService;
use crate::music_lyrics::fetch_music_lyrics;
use crate::search::{SearchService, MAX_RESULTS};
use crate::songs::{find_song, find_songs, find_songs_with_lyrics};
use crate::suspend::{is_safe_external_url, open_external_url, SuspendController};
use crate::taskbar::TaskbarController;
use crate::tray::{is_tray_window_label, TrayController};
use crate::updater::{self, AppInfo, UpdateCheckResult, UpdateManager};
use crate::window_mode::{
    MiniQueueState, MiniReadyStatus, QueueSide, WindowModeController, MINI_QUEUE_WINDOW_LABEL,
    MINI_WINDOW_LABEL,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;
use tauri::{AppHandle, Manager, State, WebviewWindow};

const MAX_SEARCH_LIMIT: usize = 40;
const MAX_LYRIC_SONGS: usize = 200;
const MAX_LRCLIB_QUERY_LENGTH: usize = 200;
const MAX_TRANSLATION_LENGTH: usize = 1_000;
const MAX_SEED_LYRIC_LINES: usize = 2_000;
const MAX_NEW_PLAYLIST_TRACKS: usize = 500;

pub struct AppState {
    pub(crate) background: background::Background,
    pub db: Arc<Database>,
    pub(crate) lyrics_backup: crate::lyrics_restore::Pending,
    pub cache: Arc<LookupCache>,
    pub account: AccountManager,
    pub ai: AiTranslateManager,
    pub yt: Arc<InnerTube>,
    pub music: Arc<MusicService>,
    pub search: Arc<SearchService>,
    pub player: Arc<NativeAudioEngine>,
    pub suspend: SuspendController,
    pub taskbar: TaskbarController,
    pub tray: TrayController,
    pub window_mode: WindowModeController,
    pub updater: UpdateManager,
}

fn arg(args: &[Value], index: usize) -> &Value {
    args.get(index).unwrap_or(&Value::Null)
}

fn read_validated_str<'a>(
    val: &'a Value,
    pred: fn(&str) -> bool,
    err: &'static str,
) -> AppResult<&'a str> {
    val.as_str()
        .filter(|s| pred(s))
        .ok_or_else(|| AppError::user(err))
}

fn read_video_id_str(val: &Value) -> AppResult<&str> {
    read_validated_str(val, is_video_id, "영상 ID가 올바르지 않습니다.")
}

fn read_video_id(val: &Value) -> AppResult<String> {
    read_video_id_str(val).map(str::to_string)
}

fn read_music_id_str(val: &Value) -> AppResult<&str> {
    read_validated_str(val, is_music_id, BAD_REQUEST)
}

fn read_browse_params_str(val: &Value) -> AppResult<&str> {
    read_validated_str(val, is_browse_params, BAD_REQUEST)
}

fn read_continuation_token_str(val: &Value) -> AppResult<&str> {
    read_validated_str(val, is_continuation_token, BAD_REQUEST)
}

fn read_query_str(val: &Value) -> AppResult<&str> {
    let text = val.as_str().unwrap_or("").trim();
    let len = text.chars().count();
    if len == 0 || len > MAX_QUERY_LENGTH {
        return Err(AppError::user(format!(
            "검색어는 1~{MAX_QUERY_LENGTH}자로 입력해 주세요."
        )));
    }
    Ok(text)
}

fn read_bounded_str<'a>(val: &'a Value, max_chars: usize, label: &str) -> AppResult<&'a str> {
    let Some(s) = val.as_str() else {
        return Err(AppError::user(BAD_REQUEST));
    };
    if s.chars().count() > max_chars {
        return Err(AppError::user(format!(
            "{label} {max_chars}자까지 입력할 수 있습니다."
        )));
    }
    Ok(s)
}

fn read_playlist_name_str(val: &Value) -> AppResult<&str> {
    read_bounded_str(val, MAX_PLAYLIST_NAME_LENGTH, "이름은")
}

fn json_as_exact_i64(val: &Value) -> Option<i64> {
    if let Some(n) = val.as_i64() {
        Some(n)
    } else if let Some(f) = val.as_f64() {
        // BE-14: `i64::MAX as f64` rounds up to 2^63, so strict `<` prevents 2^63 saturating to i64::MAX.
        (f.is_finite() && f.fract() == 0.0 && f >= i64::MIN as f64 && f < i64::MAX as f64)
            .then_some(f as i64)
    } else {
        None
    }
}

fn read_volume(val: &Value) -> AppResult<u8> {
    // BE-14: monotonic round+clamp in [0, 100], rejecting non-finite (never blasting 0.5 -> 100).
    let v = val
        .as_f64()
        .filter(|v| v.is_finite())
        .ok_or_else(|| AppError::user(BAD_REQUEST))?;
    Ok(v.clamp(0.0, 100.0).round() as u8)
}

fn read_int(val: &Value, fallback: usize, min: usize, max: usize) -> usize {
    match json_as_exact_i64(val) {
        Some(n) => n.clamp(min as i64, max as i64) as usize,
        None => fallback,
    }
}

fn read_lrclib_search(val: &Value) -> AppResult<LrclibSearch> {
    let read_field = |key: &str| -> &str {
        val.get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
    };
    let q = read_field("q");
    let track = read_field("track");
    let artist = read_field("artist");
    if q.is_empty() && track.is_empty() {
        return Err(AppError::user("검색어를 입력해 주세요."));
    }
    if q.chars().count() > MAX_LRCLIB_QUERY_LENGTH
        || track.chars().count() > MAX_LRCLIB_QUERY_LENGTH
        || artist.chars().count() > MAX_LRCLIB_QUERY_LENGTH
    {
        return Err(AppError::user(format!(
            "검색어는 {MAX_LRCLIB_QUERY_LENGTH}자까지 입력할 수 있습니다."
        )));
    }
    if !q.is_empty() {
        Ok(LrclibSearch::Query(q.to_string()))
    } else {
        Ok(LrclibSearch::TrackArtist {
            track: track.to_string(),
            artist: artist.to_string(),
        })
    }
}

fn read_lyrics_search(val: &Value) -> AppResult<LyricsSearchRequest> {
    let query = read_lrclib_search(val)?;
    let provider = match val.get("provider").and_then(Value::as_str) {
        None | Some("") | Some("all") => LyricsProviderFilter::All,
        Some("lrclib") => LyricsProviderFilter::Lrclib,
        Some("netease") => LyricsProviderFilter::Netease,
        Some("qqmusic") => LyricsProviderFilter::Qqmusic,
        Some(_) => return Err(AppError::user(BAD_REQUEST)),
    };
    let video_id = match val.get("videoId") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let s = v.as_str().unwrap_or("");
            if s.is_empty() {
                None
            } else if is_video_id(s) {
                Some(s.to_string())
            } else {
                return Err(AppError::user(BAD_REQUEST));
            }
        }
    };
    Ok(LyricsSearchRequest {
        query,
        provider,
        video_id,
    })
}

fn read_move_target(val: &Value) -> AppResult<MoveTarget> {
    if let Some(after) = val.get("after") {
        return Ok(MoveTarget::After {
            after: read_video_id(after)?,
        });
    }
    if let Some(before) = val.get("before") {
        return Ok(MoveTarget::Before {
            before: read_video_id(before)?,
        });
    }
    Err(AppError::user(BAD_REQUEST))
}

fn read_entry_id(value: &Value) -> AppResult<Option<&str>> {
    if value.is_null() {
        return Ok(None);
    }
    value.as_str().filter(|id| is_continuation_token(id)).map(Some)
        .ok_or_else(|| AppError::user(BAD_REQUEST))
}

fn read_audio_quality(val: &Value) -> AppResult<AudioQuality> {
    match val.as_str() {
        Some("high") => Ok(AudioQuality::High),
        Some("normal") => Ok(AudioQuality::Normal),
        Some("low") => Ok(AudioQuality::Low),
        _ => Err(AppError::user(BAD_REQUEST)),
    }
}

fn read_crossfade_seconds(val: &Value) -> AppResult<u8> {
    let seconds = json_as_exact_i64(val).ok_or_else(|| AppError::user(BAD_REQUEST))?;
    if !(0..=12).contains(&seconds) {
        return Err(AppError::user(BAD_REQUEST));
    }
    Ok(seconds as u8)
}

fn read_optional_video_id(val: &Value) -> AppResult<Option<String>> {
    if val.is_null() {
        return Ok(None);
    }
    read_video_id(val).map(Some)
}

fn read_optional_browse_params_str(val: &Value) -> AppResult<&str> {
    if val.is_null() {
        return Ok("");
    }
    read_browse_params_str(val)
}

fn read_playlist_privacy(val: &Value) -> AppResult<PlaylistPrivacy> {
    match val.as_str().and_then(PlaylistPrivacy::parse_str) {
        Some(p) => Ok(p),
        None => Err(AppError::user(BAD_REQUEST)),
    }
}

fn read_playlist_description_str(val: &Value) -> AppResult<&str> {
    read_bounded_str(val, MAX_PLAYLIST_DESCRIPTION_LENGTH, "설명은")
}

fn read_eq_bands(val: &Value) -> AppResult<[f32; EQ_BAND_COUNT]> {
    let Some(arr) = val.as_array() else {
        return Err(AppError::user(BAD_REQUEST));
    };
    if arr.len() != EQ_BAND_COUNT {
        return Err(AppError::user(BAD_REQUEST));
    }
    let mut bands = [0.0_f32; EQ_BAND_COUNT];
    for (dst, item) in bands.iter_mut().zip(arr.iter()) {
        let Some(v) = item.as_f64().filter(|x| x.is_finite()) else {
            return Err(AppError::user(BAD_REQUEST));
        };
        *dst = clamp_eq_band_db(v as f32);
    }
    Ok(bands)
}

fn read_ai_provider(val: &Value) -> AppResult<AiProvider> {
    val.as_str()
        .and_then(AiProvider::parse_str)
        .ok_or_else(|| AppError::user(BAD_REQUEST))
}

fn read_lyrics_version(val: &Value) -> AppResult<i64> {
    json_as_exact_i64(val)
        .filter(|version| (0..=9_007_199_254_740_991).contains(version))
        .ok_or_else(|| AppError::user(BAD_REQUEST))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TranslationSeedPayload {
    source: LyricsSource,
    synced: bool,
    lines: Vec<LyricLine>,
}

fn read_translation_seed(
    val: &Value,
) -> AppResult<Option<(LyricsSource, bool, Vec<LyricLine>)>> {
    if val.is_null() {
        return Ok(None);
    }
    let mut payload =
        TranslationSeedPayload::deserialize(val).map_err(|_| AppError::user(BAD_REQUEST))?;
    if payload.source != LyricsSource::Ytmusic
        || payload.lines.is_empty()
        || payload.lines.len() > MAX_SEED_LYRIC_LINES
    {
        return Err(AppError::user(BAD_REQUEST));
    }
    for line in &mut payload.lines {
        if line.start_ms < 0
            || line.end_ms.is_some_and(|end| end < line.start_ms)
            || line.text.chars().count() > MAX_TRANSLATION_LENGTH
        {
            return Err(AppError::user(BAD_REQUEST));
        }
        line.translation = None;
    }
    Ok(Some((payload.source, payload.synced, payload.lines)))
}

fn is_valid_lrclib_id(id: i64) -> bool {
    id > 0
}

fn is_valid_shift_delta(delta: i64) -> bool {
    delta != 0 && delta.unsigned_abs() <= MAX_SHIFT_MS as u64
}

fn is_mini_ready_label(label: &str) -> bool {
    label == MINI_WINDOW_LABEL
}

fn is_mini_queue_ready_label(label: &str) -> bool {
    label == MINI_QUEUE_WINDOW_LABEL
}

fn is_mini_allowed_channel(channel: &str) -> bool {
    matches!(
        channel,
        "songs:get"
            | "player:state"
            | "player:play"
            | "player:pause"
            | "player:seek"
            | "player:setVolume"
            | "player:setMuted"
            | "player:triggerKey"
            | "player:jumpTo"
            | "airplay:state"
            | "window:setMiniMode"
            | "window:isMiniMode"
    )
}

fn window_allows_channel(label: &str, channel: &str) -> bool {
    label == "main"
        || (is_mini_window_label(label) && is_mini_allowed_channel(channel))
        || (label == MINI_WINDOW_LABEL && matches!(channel, "player:connect" | "lyrics:stored"))
}

/// Direct typed IPC payload serialized once by Tauri without building intermediate `serde_json::Value` trees.
#[derive(Serialize)]
#[serde(untagged)]
pub enum IpcData {
    Null,
    Bool(bool),
    SongSearchPage(SongSearchPage),
    Song(Option<Box<Song>>),
    SongPreview(Option<SongPreview>),
    Tracks(Vec<Track>),
    LyricsPage { tracks: Vec<Track>, total: usize },
    StoredLyrics(LyricsSnapshot),
    BackupPreview(Option<crate::lyrics_restore::Preview>),
    BackupComparison(crate::lyrics_restore::Comparison),
    BackupResult(crate::lyrics_restore::Restored),
    LyricsCandidates(Vec<LyricsCandidate>),
    SaveLyricsResult(SaveLyricsResult),
    TranslatedCount {
        #[serde(rename = "translatedCount")]
        translated_count: usize,
    },
    LyricsHistory(Vec<LyricsHistoryEntry>),
    Home(Arc<MusicHome>),
    Suggestions(SearchSuggestions),
    History(Vec<HistorySection>),
    TrackMenu(Box<TrackMenuInfo>),
    MusicSearch(Arc<MusicSearch>),
    Collection(Arc<MusicCollection>),
    #[serde(rename_all = "camelCase")]
    CollectionInfo {
        saved: Option<bool>,
        editable: bool,
        artist_runs: Vec<crate::models::ArtistRun>,
    },
    Artist(Arc<MusicArtist>),
    Browse(Arc<MusicBrowse>),
    Shelves(Arc<Vec<MusicShelf>>),
    Library(Arc<MusicLibrary>),
    LikedIds(Vec<String>),
    EditablePlaylists(Vec<EditablePlaylist>),
    EditablePlaylist(EditablePlaylist),
    PlayerState(Box<PlayerState>),
    AirPlayState(Box<AirPlayState>),
    AccountStatus(AccountStatus),
    AiConfig(AiConfigSummary),
    AiTestResult(TestAiProviderResult),
    AiTranslateResult(TranslateLyricsResult),
    AppInfo(AppInfo),
    UpdateCheck(Box<UpdateCheckResult>),
}

#[derive(Serialize)]
#[serde(untagged)]
pub enum IpcResponse {
    Ok { ok: bool, value: IpcData },
    Err { ok: bool, error: String },
}

impl IpcResponse {
    fn ok(value: IpcData) -> Self {
        Self::Ok { ok: true, value }
    }

    fn err(error: impl Into<String>) -> Self {
        Self::Err {
            ok: false,
            error: error.into(),
        }
    }
}

#[tauri::command]
pub async fn ipc_call(
    window: WebviewWindow,
    app: AppHandle,
    state: State<'_, AppState>,
    channel: String,
    args: Vec<Value>,
) -> Result<IpcResponse, String> {
    if !window_allows_channel(window.label(), &channel) {
        return Ok(IpcResponse::err("허용되지 않은 요청입니다."));
    }

    match dispatch(&app, &state, &channel, &args).await {
        Ok(val) => Ok(IpcResponse::ok(val)),
        Err(err) => {
            if matches!(err, AppError::Internal(_)) {
                log::error!("{channel} 요청 처리 오류: {err}");
            }
            Ok(IpcResponse::err(err.user_message()))
        }
    }
}

async fn dispatch(
    app: &AppHandle,
    state: &AppState,
    channel: &str,
    args: &[Value],
) -> AppResult<IpcData> {
    match channel {
        "songs:search" => {
            let query = read_query_str(arg(args, 0))?;
            let offset = read_int(arg(args, 1), 0, 0, MAX_RESULTS);
            let limit = read_int(arg(args, 2), 8, 1, MAX_SEARCH_LIMIT);
            let page = find_songs(&state.db, &state.search, query, offset, limit).await?;
            Ok(IpcData::SongSearchPage(page))
        }
        "songs:get" => {
            #[cfg(all(debug_assertions, feature = "e2e"))]
            if crate::e2e::enabled() {
                let mut song = crate::e2e::song(arg(args, 0));
                if let Some(s) = &mut song {
                    let snapshot = read_lyrics(&state.db, &s.video_id)?;
                    s.lyrics_version = snapshot.lyrics_version;
                    if let Some(stored) = snapshot.lyrics {
                        s.lines = stored.lines;
                        s.lyrics_source = Some(stored.source);
                        s.lyrics_synced = stored.synced;
                    }
                }
                return Ok(IpcData::Song(song.map(Box::new)));
            }
            let song = match arg(args, 0).as_str() {
                Some(vid) => find_song(&state.db, &state.cache, &state.yt, vid, true).await?,
                None => None,
            };
            Ok(IpcData::Song(song.map(Box::new)))
        }
        "songs:preview" => {
            #[cfg(all(debug_assertions, feature = "e2e"))]
            if crate::e2e::enabled() {
                let preview = crate::e2e::song(arg(args, 0)).map(|s| SongPreview {
                    has_lyrics: read_lyrics(&state.db, &s.video_id)
                        .is_ok_and(|snapshot| snapshot.lyrics.is_some()),
                    video_id: s.video_id,
                    title: s.title,
                    artist: s.artist,
                    art_track: s.art_track,
                });
                return Ok(IpcData::SongPreview(preview));
            }
            let song = match arg(args, 0).as_str() {
                Some(vid) => find_song(&state.db, &state.cache, &state.yt, vid, false).await?,
                None => None,
            };
            let preview = song.map(|s| SongPreview {
                video_id: s.video_id,
                title: s.title,
                artist: s.artist,
                art_track: s.art_track,
                has_lyrics: !s.lines.is_empty(),
            });
            Ok(IpcData::SongPreview(preview))
        }
        "songs:withLyrics" => {
            let limit = read_int(arg(args, 0), MAX_LYRIC_SONGS, 1, MAX_LYRIC_SONGS);
            let offset = read_int(arg(args, 1), 0, 0, i64::MAX as usize);
            let (ids, total) = crate::lyrics_store::lyrics_page(&state.db, offset, limit)?;
            #[cfg(all(debug_assertions, feature = "e2e"))]
            if crate::e2e::enabled() {
                let tracks = ids.into_iter().map(|id| {
                    let Some(song) = crate::e2e::song(&Value::String(id.clone())) else {
                        return crate::songs::unavailable_track(id);
                    };
                    Track {
                        video_id: song.video_id, title: song.title, artist: song.artist,
                        set_video_id: None,
                        duration_sec: Some(12), art_track: Some(true), rank: None, rank_trend: None, plays: None,
                    }
                }).collect();
                return Ok(IpcData::LyricsPage { tracks, total });
            }
            let tracks = find_songs_with_lyrics(&state.cache, &state.yt, ids).await;
            Ok(IpcData::LyricsPage { tracks, total })
        }
        "lyrics:previewBackup" => {
            #[cfg(all(debug_assertions, feature = "e2e"))]
            let fixture = crate::e2e::backup_fixture();
            #[cfg(not(all(debug_assertions, feature = "e2e")))]
            let fixture = None;
            let path = if let Some(path) = fixture {
                path
            } else if let Some(path) = crate::lyrics_export::choose_path(app, None, "json").await? {
                path
            } else {
                return Ok(IpcData::BackupPreview(None));
            };
            let pending = Arc::clone(&state.lyrics_backup);
            let db = Arc::clone(&state.db);
            let preview = tokio::task::spawn_blocking(move || crate::lyrics_restore::preview(&db, &pending, path))
                .await.map_err(|e| AppError::internal(e.to_string()))??;
            Ok(IpcData::BackupPreview(Some(preview)))
        }
        "lyrics:compareBackup" => {
            let token = arg(args, 0).as_str().ok_or_else(|| AppError::user(BAD_REQUEST))?.to_owned();
            let video_id = read_video_id(arg(args, 1))?;
            let pending = Arc::clone(&state.lyrics_backup);
            let db = Arc::clone(&state.db);
            let comparison = tokio::task::spawn_blocking(move || {
                crate::lyrics_restore::compare(&db, &pending, &token, &video_id)
            }).await.map_err(|e| AppError::internal(e.to_string()))??;
            Ok(IpcData::BackupComparison(comparison))
        }
        "lyrics:applyBackup" | "lyrics:cancelBackup" => {
            let token = arg(args, 0).as_str().ok_or_else(|| AppError::user(BAD_REQUEST))?;
            let pending = crate::lyrics_restore::take(&state.lyrics_backup, token)?;
            if channel == "lyrics:cancelBackup" {
                return Ok(IpcData::Null);
            }
            let overwrite_ids = arg(args, 1).as_array().ok_or_else(|| AppError::user(BAD_REQUEST))?
                .iter().map(|id| read_video_id_str(id).map(str::to_owned))
                .collect::<AppResult<_>>()?;
            let db = Arc::clone(&state.db);
            let result = tokio::task::spawn_blocking(move || pending.apply(&db, overwrite_ids))
                .await.map_err(|e| AppError::internal(e.to_string()))??;
            Ok(IpcData::BackupResult(result))
        }
        "lyrics:stored" => {
            let id = read_video_id_str(arg(args, 0))?;
            Ok(IpcData::StoredLyrics(read_lyrics(&state.db, id)?))
        }
        "lyrics:export" | "lyrics:backup" => {
            let export = if channel == "lyrics:backup" {
                crate::lyrics_export::Export::Backup
            } else {
                let name = arg(args, 0).as_str().ok_or_else(|| AppError::user(BAD_REQUEST))?;
                let synced = arg(args, 1).as_bool().ok_or_else(|| AppError::user(BAD_REQUEST))?;
                let text = arg(args, 2).as_str().filter(|s| !s.trim().is_empty() && !s.contains('\0'))
                    .ok_or_else(|| AppError::user(BAD_REQUEST))?;
                crate::lyrics_export::Export::Song { name: name.to_owned(), synced, text: text.to_owned() }
            };
            let saved = crate::lyrics_export::save(app, Arc::clone(&state.db), export).await?;
            Ok(IpcData::Bool(saved))
        }
        "lyrics:search" => {
            let input = read_lyrics_search(arg(args, 0))?;
            let found = search_lyrics_all(&state.yt, &state.cache, &input)
                .await
                .map_err(|_| AppError::user(LYRICS_SEARCH_DOWN))?;
            Ok(IpcData::LyricsCandidates(found))
        }
        "lyrics:save" => {
            let vid = read_video_id_str(arg(args, 0))?;
            let expected_version = read_lyrics_version(arg(args, 2))?;
            let req = SaveLyricsRequest::deserialize(arg(args, 1))
                .map_err(|_| AppError::user(BAD_REQUEST))?;
            let (source, lrclib_id, lyrics): (LyricsSource, Option<i64>, Lyrics) = match req {
                SaveLyricsRequest::Lrclib { lrclib_id } => {
                    if !is_valid_lrclib_id(lrclib_id) {
                        return Err(AppError::user(BAD_REQUEST));
                    }
                    let found = fetch_lrclib_lyrics(state.yt.http(), lrclib_id)
                        .await
                        .map_err(|_| AppError::user(LRCLIB_DOWN))?;
                    let Some(l) = found else {
                        return Err(AppError::user("LRCLIB에서 가사를 찾을 수 없습니다."));
                    };
                    (LyricsSource::Lrclib, Some(lrclib_id), l)
                }
                SaveLyricsRequest::Netease { song_id } => {
                    if song_id <= 0 {
                        return Err(AppError::user(BAD_REQUEST));
                    }
                    let found = fetch_netease_lyrics(state.yt.http(), &state.cache, song_id, "")
                        .await
                        .map_err(|_| AppError::user(LYRICS_SEARCH_DOWN))?;
                    let Some(l) = found else {
                        return Err(AppError::user("NetEase에서 가사를 찾을 수 없습니다."));
                    };
                    (LyricsSource::Netease, None, l)
                }
                SaveLyricsRequest::Qqmusic { song_mid } => {
                    if !is_valid_qq_song_mid(&song_mid) {
                        return Err(AppError::user(BAD_REQUEST));
                    }
                    let found = fetch_qqmusic_lyrics(state.yt.http(), &state.cache, &song_mid)
                        .await
                        .map_err(|_| AppError::user(LYRICS_SEARCH_DOWN))?;
                    let Some(l) = found else {
                        return Err(AppError::user("QQ Music에서 가사를 찾을 수 없습니다."));
                    };
                    (LyricsSource::Qqmusic, None, l)
                }
                SaveLyricsRequest::Ytmusic => {
                    let found = fetch_music_lyrics(&state.yt, &state.cache, vid)
                        .await
                        .map_err(|_| AppError::user(MUSIC_LYRICS_DOWN))?;
                    let Some(l) = found else {
                        return Err(AppError::user("YouTube Music에 이 곡의 가사가 없습니다."));
                    };
                    (
                        LyricsSource::Ytmusic,
                        None,
                        Lyrics {
                            synced: l.synced,
                            lines: l.lines,
                        },
                    )
                }
                SaveLyricsRequest::Manual { text, preview } => {
                    let l = parse_manual_lyrics(&text).map_err(AppError::user)?;
                    if preview.as_ref().is_some_and(|shown| shown != &l) {
                        return Err(AppError::user("미리보기와 저장할 가사가 다릅니다. 입력 형식을 확인해 주세요."));
                    }
                    (LyricsSource::Manual, None, l)
                }
            };
            let line_count = lyrics.lines.len();
            let carried = save_lyrics(
                &state.db,
                vid,
                source,
                lrclib_id,
                lyrics.synced,
                lyrics.lines,
                expected_version,
            )?;
            Ok(IpcData::SaveLyricsResult(SaveLyricsResult {
                line_count,
                carried,
            }))
        }
        "lyrics:delete" => {
            let vid = read_video_id_str(arg(args, 0))?;
            let expected_version = read_lyrics_version(arg(args, 1))?;
            if !delete_lyrics(&state.db, vid, expected_version)? {
                return Err(AppError::user("등록된 가사가 없는 곡입니다."));
            }
            Ok(IpcData::Null)
        }
        "lyrics:shift" => {
            let vid = read_video_id_str(arg(args, 0))?;
            let delta = arg(args, 1)
                .as_i64()
                .ok_or_else(|| AppError::user(BAD_REQUEST))?;
            if !is_valid_shift_delta(delta) {
                return Err(AppError::user(BAD_REQUEST));
            }
            let expected_version = read_lyrics_version(arg(args, 2))?;
            match shift_saved_lyrics(&state.db, vid, delta, expected_version)? {
                ShiftLyricsResult::Shifted => Ok(IpcData::Null),
                ShiftLyricsResult::Missing => Err(AppError::user("등록된 가사가 없는 곡입니다.")),
                ShiftLyricsResult::Unsynced => Err(AppError::user(
                    "싱크가 없는 가사입니다. 먼저 싱크를 맞춰 주세요.",
                )),
                ShiftLyricsResult::Early => Err(AppError::user(
                    "첫 줄이 곡의 시작보다 앞서게 됩니다. 덜 당겨 주세요.",
                )),
                ShiftLyricsResult::Overflow => Err(AppError::user(
                    "가사 시간이 허용 범위를 초과합니다. 덜 늦춰 주세요.",
                )),
            }
        }
        "lyrics:translate" => {
            let vid = read_video_id_str(arg(args, 0))?;
            let Some(arr) = arg(args, 1).as_array() else {
                return Err(AppError::user(BAD_REQUEST));
            };
            let mut translations = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(s) = item.as_str() else {
                    return Err(AppError::user(BAD_REQUEST));
                };
                if s.chars().count() > MAX_TRANSLATION_LENGTH {
                    return Err(AppError::user(format!(
                        "번역은 한 줄에 {MAX_TRANSLATION_LENGTH}자까지 입력할 수 있습니다."
                    )));
                }
                translations.push(s);
            }
            let seed = read_translation_seed(arg(args, 2))?;
            let expected_version = read_lyrics_version(arg(args, 3))?;
            match save_translations_or_seed(&state.db, vid, &translations, seed, expected_version)? {
                SaveTranslationsResult::Saved => {
                    let count = translations.iter().filter(|t| !t.trim().is_empty()).count();
                    Ok(IpcData::TranslatedCount {
                        translated_count: count,
                    })
                }
                SaveTranslationsResult::Missing => {
                    Err(AppError::user("등록된 가사가 없는 곡입니다."))
                }
                SaveTranslationsResult::Mismatch => Err(AppError::user(
                    "가사가 변경되었습니다. 창을 닫고 다시 시도해 주세요.",
                )),
            }
        }
        "lyrics:history" => {
            let vid = read_video_id_str(arg(args, 0))?;
            let history = read_lyrics_history(&state.db, vid)?;
            Ok(IpcData::LyricsHistory(history))
        }
        "lyrics:restore" => {
            let vid = read_video_id_str(arg(args, 0))?;
            let history_id = arg(args, 1)
                .as_i64()
                .ok_or_else(|| AppError::user(BAD_REQUEST))?;
            if history_id < 1 {
                return Err(AppError::user(BAD_REQUEST));
            }
            let expected_version = read_lyrics_version(arg(args, 2))?;
            match restore_lyrics(&state.db, vid, history_id, expected_version)? {
                RestoreLyricsResult::Restored => Ok(IpcData::Null),
                RestoreLyricsResult::Missing => Err(AppError::user(
                    "해당 버전을 찾을 수 없습니다. 이미 복원된 버전일 수 있습니다.",
                )),
            }
        }
        "music:home" => {
            let params = read_optional_browse_params_str(arg(args, 0))?;
            Ok(IpcData::Home(state.music.fetch_home(params).await?))
        }
        "music:homeMore" => {
            let token = read_continuation_token_str(arg(args, 0))?;
            Ok(IpcData::Home(state.music.fetch_home_more(token).await?))
        }
        "music:refresh" => {
            state.music.clear_cache();
            Ok(IpcData::Null)
        }
        "music:suggestions" => {
            let q = read_query_str(arg(args, 0))?;
            Ok(IpcData::Suggestions(
                state.music.fetch_search_suggestions(q).await?,
            ))
        }
        "music:history" => Ok(IpcData::History(state.music.fetch_history().await?)),
        "music:trackMenu" => {
            let vid = read_video_id_str(arg(args, 0))?;
            Ok(IpcData::TrackMenu(Box::new(
                state.music.fetch_track_menu(vid).await?,
            )))
        }
        "music:search" => {
            let q = read_query_str(arg(args, 0))?;
            Ok(IpcData::MusicSearch(state.music.search_music(q).await?))
        }
        "music:collectionInfo" => {
            let id = read_music_id_str(arg(args, 1))?;
            let collection = match arg(args, 0).as_str() {
                Some("album") => state.music.fetch_album(id).await?,
                Some("playlist") => {
                    state.music.playlist_page(id, crate::music::PlaylistLoad::First).await?
                }
                _ => return Err(AppError::user(BAD_REQUEST)),
            };
            Ok(IpcData::CollectionInfo {
                saved: collection.saved,
                editable: collection.editable,
                artist_runs: collection.artist_runs.clone(),
            })
        }
        "music:album" => {
            let id = read_music_id_str(arg(args, 0))?;
            Ok(IpcData::Collection(state.music.fetch_album(id).await?))
        }
        "music:playlistPage" => {
            let id = read_music_id_str(arg(args, 0))?;
            use crate::music::PlaylistLoad;
            let mode = match arg(args, 1).as_str() {
                Some("first") => PlaylistLoad::First,
                Some("next") => PlaylistLoad::Next(
                    arg(args, 2).as_u64().and_then(|n| usize::try_from(n).ok())
                        .ok_or_else(|| AppError::user(BAD_REQUEST))?,
                ),
                Some("all") => PlaylistLoad::All,
                _ => return Err(AppError::user(BAD_REQUEST)),
            };
            Ok(IpcData::Collection(state.music.playlist_page(id, mode).await?))
        }
        "music:playlist" => {
            let id = read_music_id_str(arg(args, 0))?;
            Ok(IpcData::Collection(state.music.fetch_playlist(id).await?))
        }
        "music:artist" => {
            let id = read_music_id_str(arg(args, 0))?;
            Ok(IpcData::Artist(state.music.fetch_artist(id).await?))
        }
        "music:browse" => {
            let id = read_music_id_str(arg(args, 0))?;
            let params = read_browse_params_str(arg(args, 1))?;
            Ok(IpcData::Browse(state.music.fetch_browse(id, params).await?))
        }
        "music:upNext" => {
            let vid = read_video_id_str(arg(args, 0))?;
            Ok(IpcData::Tracks(state.music.fetch_up_next(vid).await?))
        }
        "music:related" => {
            let vid = read_video_id_str(arg(args, 0))?;
            Ok(IpcData::Shelves(state.music.fetch_related(vid).await?))
        }
        "music:radio" => {
            let id = read_music_id_str(arg(args, 0))?;
            let params = read_optional_browse_params_str(arg(args, 1))?;
            Ok(IpcData::Tracks(state.music.fetch_radio(id, params).await?))
        }
        "library:get" => Ok(IpcData::Library(state.music.fetch_library().await?)),
        "library:likedIds" => Ok(IpcData::LikedIds(
            library::fetch_liked_ids(&state.music).await?,
        )),
        "library:setLiked" => {
            let vid = read_video_id_str(arg(args, 0))?;
            let liked = arg(args, 1)
                .as_bool()
                .ok_or_else(|| AppError::user(BAD_REQUEST))?;
            library::set_liked(&state.music, vid, liked).await?;
            Ok(IpcData::Null)
        }
        "library:setDisliked" => {
            let vid = read_video_id_str(arg(args, 0))?;
            let disliked = arg(args, 1)
                .as_bool()
                .ok_or_else(|| AppError::user(BAD_REQUEST))?;
            library::set_disliked(&state.music, vid, disliked).await?;
            Ok(IpcData::Null)
        }
        "library:setSaved" => {
            let kind = match arg(args, 0).as_str() {
                Some("album") => CollectionKind::Album,
                Some("playlist") => CollectionKind::Playlist,
                _ => return Err(AppError::user(BAD_REQUEST)),
            };
            let id = read_music_id_str(arg(args, 1))?;
            let saved = arg(args, 2)
                .as_bool()
                .ok_or_else(|| AppError::user(BAD_REQUEST))?;
            library::set_saved(&state.music, kind, id, saved).await?;
            Ok(IpcData::Null)
        }
        "library:setSubscribed" => {
            let id = read_music_id_str(arg(args, 0))?;
            let subscribed = arg(args, 1)
                .as_bool()
                .ok_or_else(|| AppError::user(BAD_REQUEST))?;
            library::set_subscribed(&state.music, id, subscribed).await?;
            Ok(IpcData::Null)
        }
        "library:sendFeedback" => {
            let token = arg(args, 0)
                .as_str()
                .filter(|s| is_feedback_token(s))
                .ok_or_else(|| AppError::user(BAD_REQUEST))?;
            library::send_feedback(&state.music, token).await?;
            Ok(IpcData::Null)
        }
        "library:editablePlaylists" => {
            let vid = read_video_id_str(arg(args, 0))?;
            Ok(IpcData::EditablePlaylists(
                library::fetch_editable_playlists(&state.music, vid).await?,
            ))
        }
        "library:createPlaylist" => {
            let name = read_playlist_name_str(arg(args, 0))?;
            let Some(arr) = arg(args, 1).as_array() else {
                return Err(AppError::user(BAD_REQUEST));
            };
            if arr.len() > MAX_NEW_PLAYLIST_TRACKS {
                return Err(AppError::user(format!(
                    "새 플레이리스트에는 한 번에 {MAX_NEW_PLAYLIST_TRACKS}곡까지 담을 수 있습니다."
                )));
            }
            let mut vids = Vec::with_capacity(arr.len());
            for v in arr {
                vids.push(read_video_id_str(v)?);
            }
            let privacy = if arg(args, 2).is_null() {
                PlaylistPrivacy::Private
            } else {
                read_playlist_privacy(arg(args, 2))?
            };
            let description = if arg(args, 3).is_null() {
                ""
            } else {
                read_playlist_description_str(arg(args, 3))?
            };
            Ok(IpcData::EditablePlaylist(
                library::create_playlist(&state.music, name, &vids, privacy, description).await?,
            ))
        }
        "library:renamePlaylist" => {
            let id = read_music_id_str(arg(args, 0))?;
            let name = read_playlist_name_str(arg(args, 1))?;
            library::update_playlist(&state.music, id, Some(name), None, None).await?;
            Ok(IpcData::Null)
        }
        "library:updatePlaylist" => {
            let id = read_music_id_str(arg(args, 0))?;
            let patch = arg(args, 1);
            let name = match patch.get("name") {
                Some(v) if !v.is_null() => Some(read_playlist_name_str(v)?),
                _ => None,
            };
            let description = match patch.get("description") {
                Some(v) if !v.is_null() => Some(read_playlist_description_str(v)?),
                _ => None,
            };
            let privacy = match patch.get("privacy") {
                Some(v) if !v.is_null() => Some(read_playlist_privacy(v)?),
                _ => None,
            };
            library::update_playlist(&state.music, id, name, description, privacy).await?;
            Ok(IpcData::Null)
        }
        "library:deletePlaylist" => {
            let id = read_music_id_str(arg(args, 0))?;
            library::delete_playlist(&state.music, id).await?;
            Ok(IpcData::Null)
        }
        "library:addToPlaylist" => {
            let id = read_music_id_str(arg(args, 0))?;
            let vid = read_video_id_str(arg(args, 1))?;
            let allow_duplicate = arg(args, 2).as_bool() == Some(true);
            library::add_to_playlist(&state.music, id, vid, allow_duplicate).await?;
            Ok(IpcData::Null)
        }
        "library:removeFromPlaylist" => {
            let id = read_music_id_str(arg(args, 0))?;
            let vid = read_video_id_str(arg(args, 1))?;
            let entry = read_entry_id(arg(args, 2))?;
            library::remove_from_playlist(&state.music, id, vid, entry).await?;
            Ok(IpcData::Null)
        }
        "library:movePlaylistTrack" => {
            let id = read_music_id_str(arg(args, 0))?;
            let moved = read_video_id_str(arg(args, 1))?;
            let target = read_move_target(arg(args, 2))?;
            let neighbor = match &target {
                MoveTarget::After { after } => after.as_str(),
                MoveTarget::Before { before } => before.as_str(),
            };
            let entry = read_entry_id(arg(args, 3))?;
            let anchor = read_entry_id(arg(args, 4))?;
            if (neighbor == moved && (entry.is_none() || anchor.is_none())) || (entry.is_some() && entry == anchor) {
                return Err(AppError::user(BAD_REQUEST));
            }
            library::move_playlist_track(&state.music, id, moved, &target, entry, anchor).await?;
            Ok(IpcData::Null)
        }
        "player:state" => Ok(IpcData::PlayerState(Box::new(state.player.state()))),
        "player:load" => {
            let vid = read_video_id(arg(args, 0))?;
            let autoplay = arg(args, 1).as_bool() == Some(true);
            let start_ms = arg(args, 2)
                .as_f64()
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(|v| (v.round() as u64).min(i64::MAX as u64))
                .unwrap_or(0);
            let duration_ms = arg(args, 3)
                .as_f64()
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(|v| (v.round() as u64).min(i64::MAX as u64))
                .unwrap_or(0);
            state
                .player
                .load_at_with_duration(vid, autoplay, start_ms, duration_ms);
            Ok(IpcData::Null)
        }
        "player:play" => {
            state.player.play();
            Ok(IpcData::Null)
        }
        // Only the failed player can request sign-in. The mini window has no account IPC access.
        "player:connect" => {
            if state.player.state().error == Some(crate::models::PlaybackError::Account) {
                #[cfg(all(debug_assertions, feature = "e2e"))]
                if crate::e2e::enabled() {
                    // Do not open a real Google login window in the isolated test profile.
                    return Err(AppError::user("테스트 로그인 취소"));
                }
                if state.account.is_connected() {
                    state.player.play();
                } else {
                    state.account.open_login(app)?;
                }
            }
            Ok(IpcData::Null)
        }
        "player:pause" => {
            state.player.pause();
            Ok(IpcData::Null)
        }
        "player:seek" => {
            let ms = arg(args, 0)
                .as_f64()
                .filter(|v| v.is_finite())
                .ok_or_else(|| AppError::user(BAD_REQUEST))?;
            state.player.seek(ms.max(0.0).round() as u64);
            Ok(IpcData::Null)
        }
        "player:setVolume" => {
            state.player.set_volume(read_volume(arg(args, 0))?);
            Ok(IpcData::Null)
        }
        "player:setMuted" => {
            let muted = arg(args, 0).as_bool() == Some(true);
            state.player.set_muted(muted);
            Ok(IpcData::Null)
        }
        "player:setQuality" => {
            let quality = read_audio_quality(arg(args, 0))?;
            state.player.set_quality(quality);
            Ok(IpcData::Null)
        }
        "player:setCrossfade" => {
            let seconds = read_crossfade_seconds(arg(args, 0))?;
            state.player.set_crossfade(seconds);
            Ok(IpcData::Null)
        }
        "player:setNext" => {
            let vid = read_optional_video_id(arg(args, 0))?;
            state.player.set_next(vid);
            Ok(IpcData::Null)
        }
        "player:setNormalize" => {
            let enabled = arg(args, 0).as_bool() == Some(true);
            state.player.set_normalize(enabled);
            Ok(IpcData::Null)
        }
        "player:setEq" => {
            let bands = read_eq_bands(arg(args, 0))?;
            state.player.set_eq(bands);
            Ok(IpcData::Null)
        }
        "player:triggerKey" => {
            let key = match arg(args, 0).as_str() {
                Some("next") => PlayerKey::Next,
                Some("previous") => PlayerKey::Previous,
                _ => return Err(AppError::user(BAD_REQUEST)),
            };
            background::dispatch(app, Transport::Key(key));
            Ok(IpcData::Null)
        }
        "player:jumpTo" => {
            let vid = read_video_id(arg(args, 0))?;
            let index = arg(args, 1).as_u64();
            background::dispatch(app, Transport::Jump { video_id: vid, index });
            Ok(IpcData::Null)
        }
        "airplay:state" => Ok(IpcData::AirPlayState(Box::new(state.player.airplay_state()))),
        "airplay:refresh" => {
            let player = state.player.clone();
            let snapshot = tokio::task::spawn_blocking(move || player.airplay_refresh())
                .await
                .map_err(|e| AppError::internal(format!("airplay refresh task failed: {e}")))?;
            Ok(IpcData::AirPlayState(Box::new(snapshot)))
        }
        "airplay:connect" => {
            let id = arg(args, 0)
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 255)
                .ok_or_else(|| AppError::user(BAD_REQUEST))?;
            state.player.airplay_connect(id).map_err(AppError::user)?;
            Ok(IpcData::Null)
        }
        "airplay:disconnect" => {
            let player = state.player.clone();
            tokio::task::spawn_blocking(move || player.airplay_disconnect())
                .await
                .map_err(|e| AppError::internal(format!("airplay disconnect task failed: {e}")))?;
            Ok(IpcData::Null)
        }
        "airplay:setLatency" => {
            let ms = json_as_exact_i64(arg(args, 0)).ok_or_else(|| AppError::user(BAD_REQUEST))?;
            if ms < MIN_AIRPLAY_LATENCY_MS as i64 || ms > MAX_AIRPLAY_LATENCY_MS as i64 {
                return Err(AppError::user(BAD_REQUEST));
            }
            state.player.airplay_set_latency(ms as u32);
            Ok(IpcData::Null)
        }
        "account:status" => {
            let status = state.account.status();
            if status.connected && state.account.cached_profile().is_none() {
                crate::spawn_account_profile_refresh(
                    app.clone(),
                    state.suspend.clone(),
                    state.account.clone(),
                    state.yt.clone(),
                );
            }
            Ok(IpcData::AccountStatus(status))
        }
        "account:login" => {
            state.account.open_login(app)?;
            Ok(IpcData::Null)
        }
        "account:disconnect" => {
            state.player.dispose();
            state.account.disconnect(app).await?;
            crate::invalidate_session_caches(&state.yt, &state.music).await;
            Ok(IpcData::Null)
        }
        "window:minimize" => {
            if let Some(win) = app.get_webview_window("main") {
                // 재생 곡이 없어 앱 화면을 미리보기로 써야 하면, 창을 내리기 직전 WebView2 화면을 먼저 캡처한다.
                if !state.taskbar.has_ready_album_art() {
                    state
                        .taskbar
                        .capture_window_snapshot(&win, std::time::Duration::from_millis(160))
                        .await;
                }
                state.taskbar.set_minimized_preview(true);
                let _ = win.minimize();
            }
            Ok(IpcData::Null)
        }
        "window:toggleMaximize" => {
            if !state.window_mode.is_mini() {
                if let Some(win) = app.get_webview_window("main") {
                    if win.is_maximized().unwrap_or(false) {
                        let _ = win.unmaximize();
                    } else {
                        let _ = win.maximize();
                    }
                }
            }
            Ok(IpcData::Null)
        }
        "window:setMiniMode" => {
            let Some(enabled) = arg(args, 0).as_bool() else {
                return Err(AppError::user(BAD_REQUEST));
            };
            let reduced_motion = arg(args, 1).as_bool().unwrap_or(false);
            let next = state
                .window_mode
                .set_mini_mode(app, enabled, reduced_motion, &state.suspend, &state.player)
                .await;
            Ok(IpcData::Bool(next))
        }
        "window:isMiniMode" => Ok(IpcData::Bool(state.window_mode.is_mini())),
        "window:close" => {
            if let Some(win) = app.get_webview_window("main") {
                if state.player.state().status.is_playing() && !state.suspend.is_quitting() {
                    state.suspend.hide_and_schedule_suspend(app);
                } else {
                    let _ = win.close();
                }
            }
            Ok(IpcData::Null)
        }
        "window:isMaximized" => {
            let maximized = app
                .get_webview_window("main")
                .and_then(|w| w.is_maximized().ok())
                .unwrap_or(false);
            Ok(IpcData::Bool(maximized))
        }
        "app:info" => Ok(IpcData::AppInfo(updater::app_info())),
        "app:openExternal" => {
            let url = arg(args, 0)
                .as_str()
                .ok_or_else(|| AppError::user(BAD_REQUEST))?;
            let Some(canonical) = is_safe_external_url(url) else {
                return Err(AppError::user("허용되지 않은 외부 링크입니다."));
            };
            Ok(IpcData::Bool(open_external_url(&canonical)))
        }
        "app:checkUpdate" => {
            let result = state.updater.check_update(state.yt.http()).await?;
            Ok(IpcData::UpdateCheck(Box::new(result)))
        }
        "app:installUpdate" => {
            let started = state
                .updater
                .install_update(app, state, state.yt.http())
                .await?;
            Ok(IpcData::Bool(started))
        }
        "ai:config" => Ok(IpcData::AiConfig(state.ai.summary())),
        "ai:saveProvider" => {
            let input = SaveAiProviderInput::deserialize(arg(args, 0))
                .map_err(|_| AppError::user(BAD_REQUEST))?;
            Ok(IpcData::AiConfig(state.ai.save_provider(input)?))
        }
        "ai:setSelection" => {
            let provider = read_ai_provider(arg(args, 0))?;
            let model = arg(args, 1)
                .as_str()
                .ok_or_else(|| AppError::user(BAD_REQUEST))?;
            Ok(IpcData::AiConfig(state.ai.set_selection(provider, model)?))
        }
        "ai:setOptions" => {
            let options = AiTranslationOptions::deserialize(arg(args, 0))
                .map_err(|_| AppError::user(BAD_REQUEST))?;
            Ok(IpcData::AiConfig(state.ai.set_options(options)?))
        }
        "ai:listModels" => {
            let provider = read_ai_provider(arg(args, 0))?;
            Ok(IpcData::AiConfig(state.ai.list_models(provider).await?))
        }
        "ai:testProvider" => {
            let input = TestAiProviderInput::deserialize(arg(args, 0))
                .map_err(|_| AppError::user(BAD_REQUEST))?;
            Ok(IpcData::AiTestResult(state.ai.test_provider(input).await?))
        }
        "ai:translateLyrics" => {
            let input = TranslateLyricsInput::deserialize(arg(args, 0))
                .map_err(|_| AppError::user(BAD_REQUEST))?;
            Ok(IpcData::AiTranslateResult(
                state.ai.translate_lyrics(input).await?,
            ))
        }
        "ai:cancelTranslate" => {
            let request_id = arg(args, 0)
                .as_str()
                .ok_or_else(|| AppError::user(BAD_REQUEST))?;
            Ok(IpcData::Bool(state.ai.cancel_translation(request_id)))
        }
        _ => Err(AppError::user("허용되지 않은 요청입니다.")),
    }
}

#[derive(Serialize)]
pub(crate) struct TrayStatus {
    playing: bool,
    track: Option<Track>,
}

#[tauri::command]
pub(crate) fn tray_status(window: WebviewWindow, state: State<'_, AppState>) -> Option<TrayStatus> {
    is_tray_window_label(window.label()).then(|| TrayStatus {
        playing: state.player.state().status.is_playing(),
        track: state.background.track(),
    })
}

#[tauri::command]
pub fn tray_show(
    window: WebviewWindow,
    app: AppHandle,
    state: State<'_, AppState>,
    width: f64,
    height: f64,
    seq: Option<u64>,
) {
    if !is_tray_window_label(window.label()) {
        return;
    }
    state
        .tray
        .show_sized(&app, window.label(), width, height, seq);
}

#[tauri::command]
pub fn tray_run(
    window: WebviewWindow,
    app: AppHandle,
    state: State<'_, AppState>,
    action: String,
) {
    if !is_tray_window_label(window.label()) {
        return;
    }
    state
        .tray
        .run_action(&app, window.label(), &action, &state.player, &state.suspend);
}

#[tauri::command]
pub fn tray_close(window: WebviewWindow, app: AppHandle, state: State<'_, AppState>) {
    if !is_tray_window_label(window.label()) {
        return;
    }
    state.tray.close_window(&app, window.label());
}

fn is_mini_window_label(label: &str) -> bool {
    label == MINI_WINDOW_LABEL || label == MINI_QUEUE_WINDOW_LABEL
}

#[tauri::command]
pub fn mini_ready(
    window: WebviewWindow,
    app: AppHandle,
    state: State<'_, AppState>,
    commit: Option<bool>,
    probe: Option<bool>,
    reduced_motion: Option<bool>,
) -> MiniReadyStatus {
    if !is_mini_ready_label(window.label()) {
        return MiniReadyStatus {
            native_blur: false,
            reduced_motion: false,
        };
    }
    if probe.unwrap_or(false) {
        return state.window_mode.mini_ready_status();
    }
    if commit.unwrap_or(false) {
        state.window_mode.commit_mini_reveal(
            &app,
            &state.suspend,
            reduced_motion.unwrap_or(false),
        )
    } else {
        state.window_mode.notify_mini_ready(
            &app,
            &state.suspend,
            reduced_motion.unwrap_or(false),
        )
    }
}

#[tauri::command]
pub fn mini_queue_ready(window: WebviewWindow, app: AppHandle, state: State<'_, AppState>) {
    if !is_mini_queue_ready_label(window.label()) {
        return;
    }
    state.window_mode.notify_queue_ready(&app);
}

#[tauri::command]
pub fn mini_start_resize(
    window: WebviewWindow,
    app: AppHandle,
    state: State<'_, AppState>,
    left_edge: bool,
) {
    if !is_mini_window_label(window.label()) {
        return;
    }
    state.window_mode.start_mini_resize(&app, left_edge);
}

#[tauri::command]
pub async fn mini_set_queue_open(
    window: WebviewWindow,
    app: AppHandle,
    state: State<'_, AppState>,
    open: bool,
    animate_only: Option<bool>,
    reduced_motion: Option<bool>,
) -> Result<MiniQueueState, String> {
    if !is_mini_window_label(window.label()) {
        return Ok(MiniQueueState {
            open: false,
            side: QueueSide::Down,
        });
    }
    Ok(state
        .window_mode
        .set_queue_open(
            &app,
            open,
            animate_only == Some(true),
            reduced_motion == Some(true),
        )
        .await)
}

#[cfg(test)]
pub(crate) mod prop_bridge {
    use super::*;

    pub(crate) fn json_as_exact_i64(val: &Value) -> Option<i64> {
        super::json_as_exact_i64(val)
    }
    pub(crate) fn read_volume(val: &Value) -> AppResult<u8> {
        super::read_volume(val)
    }
    pub(crate) fn is_valid_shift_delta(delta: i64) -> bool {
        super::is_valid_shift_delta(delta)
    }
    pub(crate) fn is_valid_lrclib_id(id: i64) -> bool {
        super::is_valid_lrclib_id(id)
    }
    pub(crate) fn read_eq_bands(val: &Value) -> AppResult<[f32; EQ_BAND_COUNT]> {
        super::read_eq_bands(val)
    }
    pub(crate) fn read_crossfade_seconds(val: &Value) -> AppResult<u8> {
        super::read_crossfade_seconds(val)
    }
    pub(crate) fn is_mini_allowed_channel(channel: &str) -> bool {
        super::is_mini_allowed_channel(channel)
    }
    pub(crate) fn is_mini_ready_label(label: &str) -> bool {
        super::is_mini_ready_label(label)
    }
    pub(crate) fn is_mini_queue_ready_label(label: &str) -> bool {
        super::is_mini_queue_ready_label(label)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn read_move_target_parses_after_before_and_rejects_invalid() {
        assert!(matches!(
            read_move_target(&json!({ "after": "dQw4w9WgXcQ" })),
            Ok(MoveTarget::After { after }) if after == "dQw4w9WgXcQ"
        ));
        assert!(matches!(
            read_move_target(&json!({ "before": "hcb_QNndmsc" })),
            Ok(MoveTarget::Before { before }) if before == "hcb_QNndmsc"
        ));
        assert!(read_move_target(&json!({ "after": "bad" })).is_err());
        assert!(read_move_target(&json!({})).is_err());
        assert!(read_move_target(&Value::Null).is_err());
        assert_eq!(read_entry_id(&json!("row_2")).unwrap(), Some("row_2"));
        assert!(read_entry_id(&json!("")).is_err());
        assert!(read_entry_id(&json!("row\n2")).is_err());
    }

    #[test]
    fn read_audio_quality_parses_valid_tiers_and_rejects_invalid() {
        assert_eq!(read_audio_quality(&json!("high")).ok(), Some(AudioQuality::High));
        assert_eq!(read_audio_quality(&json!("normal")).ok(), Some(AudioQuality::Normal));
        assert_eq!(read_audio_quality(&json!("low")).ok(), Some(AudioQuality::Low));
        assert!(read_audio_quality(&json!("HIGH")).is_err());
        assert!(read_audio_quality(&json!("ultra")).is_err());
        assert!(read_audio_quality(&json!("")).is_err());
        assert!(read_audio_quality(&json!(3)).is_err());
        assert!(read_audio_quality(&Value::Null).is_err());
    }

    #[test]
    fn read_crossfade_seconds_validates_zero_to_twelve_integers() {
        for s in 0..=12u8 {
            assert_eq!(read_crossfade_seconds(&json!(s)).ok(), Some(s));
        }
        assert_eq!(read_crossfade_seconds(&json!(4.0)).ok(), Some(4));
        assert!(read_crossfade_seconds(&json!(-1)).is_err());
        assert!(read_crossfade_seconds(&json!(13)).is_err());
        assert!(read_crossfade_seconds(&json!(4.5)).is_err());
        assert!(read_crossfade_seconds(&json!("4")).is_err());
        assert!(read_crossfade_seconds(&json!(true)).is_err());
        assert!(read_crossfade_seconds(&Value::Null).is_err());
    }

    #[test]
    fn read_optional_video_id_accepts_null_or_valid_id_and_rejects_invalid() {
        assert_eq!(read_optional_video_id(&Value::Null).ok(), Some(None));
        assert_eq!(
            read_optional_video_id(&json!("dQw4w9WgXcQ")).ok(),
            Some(Some("dQw4w9WgXcQ".to_string()))
        );
        assert_eq!(
            read_optional_video_id(&json!("-tQAPqRoGLc")).ok(),
            Some(Some("-tQAPqRoGLc".to_string()))
        );
        assert!(read_optional_video_id(&json!("")).is_err());
        assert!(read_optional_video_id(&json!("short")).is_err());
        assert!(read_optional_video_id(&json!("waytoolongvideoid")).is_err());
        assert!(read_optional_video_id(&json!("bad!id12345")).is_err());
        assert!(read_optional_video_id(&json!(12345)).is_err());
    }

    #[test]
    fn read_eq_bands_clamps_and_validates_five_finite_bands() {
        assert_eq!(
            read_eq_bands(&json!([0, 3.5, -2.5, 18.0, -20.0])).ok(),
            Some([0.0, 3.5, -2.5, 12.0, -12.0])
        );
        assert!(read_eq_bands(&json!([0, 0, 0])).is_err());
        assert!(read_eq_bands(&json!("flat")).is_err());
        assert!(read_eq_bands(&json!([0, 0, "bad", 0, 0])).is_err());
    }

    #[test]
    fn read_playlist_privacy_parses_values() {
        assert_eq!(read_playlist_privacy(&json!("public")).ok(), Some(PlaylistPrivacy::Public));
        assert_eq!(read_playlist_privacy(&json!("UNLISTED")).ok(), Some(PlaylistPrivacy::Unlisted));
        assert_eq!(read_playlist_privacy(&json!("private")).ok(), Some(PlaylistPrivacy::Private));
        assert!(read_playlist_privacy(&json!("secret")).is_err());
    }

    #[test]
    fn mini_window_ipc_allowlist_restricts_privileged_channels() {
        assert!(window_allows_channel(MINI_WINDOW_LABEL, "player:connect"));
        assert!(!window_allows_channel(MINI_QUEUE_WINDOW_LABEL, "player:connect"));
        assert!(!window_allows_channel("google-login", "player:connect"));
        assert!(window_allows_channel(MINI_WINDOW_LABEL, "lyrics:stored"));
        assert!(!window_allows_channel(MINI_QUEUE_WINDOW_LABEL, "lyrics:stored"));
        assert!(!window_allows_channel(MINI_WINDOW_LABEL, "lyrics:save"));
        assert!(!window_allows_channel(MINI_WINDOW_LABEL, "account:login"));
        assert!(is_mini_allowed_channel("player:play"));
        assert!(is_mini_allowed_channel("player:seek"));
        assert!(is_mini_allowed_channel("player:triggerKey"));
        assert!(is_mini_allowed_channel("player:jumpTo"));
        assert!(is_mini_allowed_channel("songs:get"));
        assert!(is_mini_allowed_channel("window:setMiniMode"));
        assert!(!is_mini_allowed_channel("account:disconnect"));
        assert!(!is_mini_allowed_channel("library:deletePlaylist"));
        assert!(!is_mini_allowed_channel("player:load"));
        assert!(!is_mini_allowed_channel("window:close"));
        assert!(!is_mini_allowed_channel("app:info"));
        assert!(!is_mini_allowed_channel("app:openExternal"));
        assert!(!is_mini_allowed_channel("app:checkUpdate"));
        assert!(!is_mini_allowed_channel("app:installUpdate"));
        assert!(!is_mini_allowed_channel("music:homeMore"));
    }

    #[test]
    fn read_continuation_token_str_accepts_valid_tokens_and_rejects_invalid() {
        assert_eq!(
            read_continuation_token_str(&json!("4qmFsg_tok+1/2=3%3D.a-b")).ok(),
            Some("4qmFsg_tok+1/2=3%3D.a-b")
        );
        assert!(read_continuation_token_str(&json!("")).is_err());
        assert!(read_continuation_token_str(&json!("has space")).is_err());
        assert!(read_continuation_token_str(&json!("has\nnewline")).is_err());
        assert!(read_continuation_token_str(&json!(12345)).is_err());
        assert!(read_continuation_token_str(&Value::Null).is_err());
    }

    #[test]
    fn mini_window_command_guard_allows_mini_player_and_mini_queue_labels() {
        assert!(is_mini_window_label(MINI_WINDOW_LABEL));
        assert!(is_mini_window_label(MINI_QUEUE_WINDOW_LABEL));
        assert!(!is_mini_window_label("main"));
        assert!(!is_mini_window_label("tray-popup"));
        assert!(!is_mini_window_label("tray-menu"));
        assert!(!is_mini_window_label(""));
    }

    #[test]
    fn mini_ready_and_queue_ready_enforce_exact_window_label_isolation() {
        assert!(is_mini_ready_label(MINI_WINDOW_LABEL));
        assert!(!is_mini_ready_label(MINI_QUEUE_WINDOW_LABEL));
        assert!(!is_mini_ready_label("main"));
        assert!(!is_mini_ready_label("tray-menu"));

        assert!(is_mini_queue_ready_label(MINI_QUEUE_WINDOW_LABEL));
        assert!(!is_mini_queue_ready_label(MINI_WINDOW_LABEL));
        assert!(!is_mini_queue_ready_label("main"));
        assert!(!is_mini_queue_ready_label("tray-menu"));
    }

    #[test]
    fn shift_delta_and_lrclib_id_validation_handle_i64_min_and_non_positive_ids() {
        assert!(is_valid_shift_delta(1));
        assert!(is_valid_shift_delta(-1));
        assert!(is_valid_shift_delta(MAX_SHIFT_MS));
        assert!(is_valid_shift_delta(-MAX_SHIFT_MS));
        assert!(!is_valid_shift_delta(0));
        assert!(!is_valid_shift_delta(MAX_SHIFT_MS + 1));
        assert!(!is_valid_shift_delta(-MAX_SHIFT_MS - 1));
        assert!(!is_valid_shift_delta(i64::MIN));
        assert!(!is_valid_shift_delta(i64::MAX));

        assert!(is_valid_lrclib_id(1));
        assert!(is_valid_lrclib_id(42_000));
        assert!(!is_valid_lrclib_id(0));
        assert!(!is_valid_lrclib_id(-1));
        assert!(!is_valid_lrclib_id(i64::MIN));
    }

    #[test]
    fn direct_ipc_response_preserves_exact_json_wire_format() {
        assert_eq!(
            serde_json::to_string(&IpcResponse::ok(IpcData::Null)).unwrap(),
            r#"{"ok":true,"value":null}"#
        );
        assert_eq!(
            serde_json::to_string(&IpcResponse::ok(IpcData::Bool(true))).unwrap(),
            r#"{"ok":true,"value":true}"#
        );
        assert_eq!(
            serde_json::to_string(&IpcResponse::ok(IpcData::TranslatedCount {
                translated_count: 12,
            }))
            .unwrap(),
            r#"{"ok":true,"value":{"translatedCount":12}}"#
        );
        assert_eq!(
            serde_json::to_string(&IpcResponse::ok(IpcData::AccountStatus(AccountStatus {
                connected: true,
                email: None,
                name: None,
            })))
            .unwrap(),
            r#"{"ok":true,"value":{"connected":true}}"#
        );
        assert_eq!(
            serde_json::to_string(&IpcResponse::ok(IpcData::AccountStatus(AccountStatus {
                connected: true,
                email: Some("demo@gmail.com".to_string()),
                name: Some("MayNut".to_string()),
            })))
            .unwrap(),
            r#"{"ok":true,"value":{"connected":true,"email":"demo@gmail.com","name":"MayNut"}}"#
        );
        assert_eq!(
            serde_json::to_string(&IpcResponse::ok(IpcData::Home(Arc::new(MusicHome {
                shelves: Vec::new(),
                chips: Vec::new(),
                continuation: None,
            }))))
            .unwrap(),
            r#"{"ok":true,"value":{"shelves":[],"chips":[]}}"#
        );
        assert_eq!(
            serde_json::to_string(&IpcResponse::ok(IpcData::Home(Arc::new(MusicHome {
                shelves: Vec::new(),
                chips: Vec::new(),
                continuation: Some("4qmFsg_tok".to_string()),
            }))))
            .unwrap(),
            r#"{"ok":true,"value":{"shelves":[],"chips":[],"continuation":"4qmFsg_tok"}}"#
        );
        assert_eq!(
            serde_json::to_string(&IpcResponse::err("bad")).unwrap(),
            r#"{"ok":false,"error":"bad"}"#
        );

        let app_info_json = serde_json::to_value(IpcResponse::ok(IpcData::AppInfo(
            updater::AppInfo {
                version: "0.1.0".to_string(),
                repository_url: updater::REPO_URL.to_string(),
                releases_url: updater::RELEASES_URL.to_string(),
            },
        )))
        .unwrap();
        assert_eq!(app_info_json["ok"], true);
        assert_eq!(app_info_json["value"]["version"], "0.1.0");
        assert!(app_info_json["value"].get("installKind").is_none());
        assert_eq!(app_info_json["value"]["repositoryUrl"], updater::REPO_URL);
        assert_eq!(app_info_json["value"]["releasesUrl"], updater::RELEASES_URL);

        let update_json = serde_json::to_value(IpcResponse::ok(IpcData::UpdateCheck(Box::new(
            updater::UpdateCheckResult {
                current_version: "0.1.0".to_string(),
                latest_version: "0.2.0".to_string(),
                has_update: true,
                published_at: Some("2026-06-01T00:00:00Z".to_string()),
                release_notes: "notes".to_string(),
                release_url: updater::RELEASES_URL.to_string(),
                asset_name: Some(updater::RELEASE_ASSET_NAME.to_string()),
                asset_size: Some(1024),
                can_install: true,
            },
        ))))
        .unwrap();
        assert_eq!(update_json["ok"], true);
        assert_eq!(update_json["value"]["currentVersion"], "0.1.0");
        assert_eq!(update_json["value"]["latestVersion"], "0.2.0");
        assert_eq!(update_json["value"]["hasUpdate"], true);
        assert!(update_json["value"].get("installKind").is_none());
        assert_eq!(update_json["value"]["publishedAt"], "2026-06-01T00:00:00Z");
        assert_eq!(update_json["value"]["releaseNotes"], "notes");
        assert_eq!(update_json["value"]["releaseUrl"], updater::RELEASES_URL);
        assert_eq!(
            update_json["value"]["assetName"],
            updater::RELEASE_ASSET_NAME
        );
        assert_eq!(update_json["value"]["assetSize"], 1024);
        assert_eq!(update_json["value"]["canInstall"], true);
    }

    #[test]
    fn json_as_exact_i64_and_read_volume_enforce_be14_bounds() {
        // BE-14 (1): 2^63 (9223372036854775808) must NOT saturate to i64::MAX.
        assert_eq!(json_as_exact_i64(&json!(9223372036854775808u64)), None);
        assert_eq!(json_as_exact_i64(&json!(i64::MAX)), Some(i64::MAX));
        assert_eq!(json_as_exact_i64(&json!(i64::MIN)), Some(i64::MIN));
        assert_eq!(json_as_exact_i64(&json!(42.0)), Some(42));
        assert_eq!(json_as_exact_i64(&json!(42.5)), None);

        // BE-14 (2): fractional volume rounds+clamps cleanly instead of blasting 0.5 -> 100.
        assert_eq!(read_volume(&json!(0.5)).ok(), Some(1));
        assert_eq!(read_volume(&json!(0.4)).ok(), Some(0));
        assert_eq!(read_volume(&json!(50.5)).ok(), Some(51));
        assert_eq!(read_volume(&json!(-10.0)).ok(), Some(0));
        assert_eq!(read_volume(&json!(150.0)).ok(), Some(100));
        assert!(read_volume(&json!("50")).is_err());
        assert!(read_volume(&Value::Null).is_err());
    }

    #[test]
    fn missing_or_unsafe_lyrics_versions_are_not_treated_as_absent() {
        assert_eq!(read_lyrics_version(&json!(0)).unwrap(), 0);
        assert_eq!(read_lyrics_version(&json!(42)).unwrap(), 42);
        for invalid in [
            Value::Null, json!(-1), json!(0.1), json!("0"), json!(9_007_199_254_740_992_i64),
        ] {
            assert!(read_lyrics_version(&invalid).is_err());
        }
    }

    #[test]
    fn ai_channels_are_denied_for_mini_window_and_seed_validation_enforces_bounds() {
        for ch in [
            "ai:config",
            "ai:saveProvider",
            "ai:setSelection",
            "ai:setOptions",
            "ai:listModels",
            "ai:testProvider",
            "ai:translateLyrics",
            "ai:cancelTranslate",
        ] {
            assert!(!is_mini_allowed_channel(ch), "{ch} must be main-window only");
        }

        assert!(read_translation_seed(&Value::Null).unwrap().is_none());
        let ok_seed = read_translation_seed(&json!({
            "source": "ytmusic",
            "synced": true,
            "lines": [{ "startMs": 1000, "endMs": 2000, "text": "Hello", "translation": "ignored" }]
        }))
        .unwrap()
        .unwrap();
        assert_eq!(ok_seed.0, LyricsSource::Ytmusic);
        assert!(ok_seed.1);
        assert_eq!(ok_seed.2.len(), 1);
        assert!(ok_seed.2[0].translation.is_none());

        // Non-ytmusic source or invalid timing must be rejected
        assert!(read_translation_seed(&json!({
            "source": "manual",
            "synced": false,
            "lines": [{ "startMs": 0, "text": "Hi" }]
        }))
        .is_err());
        assert!(read_translation_seed(&json!({
            "source": "ytmusic",
            "synced": true,
            "lines": [{ "startMs": -1, "text": "Hi" }]
        }))
        .is_err());
    }
}
