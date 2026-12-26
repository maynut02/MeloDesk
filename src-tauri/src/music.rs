use crate::cache::SessionCache;
use crate::error::{AppError, AppResult, BAD_REQUEST};
use crate::innertube::{
    browse_page_type, continuation_token_from_items, find_all, find_first, find_first_matching,
    is_innertube_noise_key, parse_duration_seconds, renderer_continuation, runs_text,
    runs_text_cow, subtitle_text, ClientKind, InnerTube, SessionContext,
};
use crate::models::{
    is_browse_params, is_continuation_token, is_feedback_token, is_music_id, is_video_id,
    ArtistRun, CollectionKind, HistorySection, HistoryTrack, HomeChip, LibraryPlaylist, MenuToggle,
    MusicArtist, MusicBrowse, MusicCard, MusicCollection, MusicHome, MusicLibrary, MusicLink,
    MusicLinkKind, MusicSearch, MusicShelf, MusicTopResult, PlaylistPrivacy, PlaylistProgress, RankTrend,
    SearchSuggestionQuery, SearchSuggestions, ShelfMore, Track, TrackMenuInfo, LIKED_PLAYLIST_ID,
};
use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};
use std::any::Any;
use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const CARD_THUMBNAIL_PX: u64 = 226;
const COVER_THUMBNAIL_PX: u64 = 540;
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum PlaylistLoad {
    First,
    Next(usize),
    All,
}

const LIST_PAGES: usize = 8;
const CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const MAX_CACHED: usize = 200;
const SETTLE_MS: u64 = 1500;

/// Fixed-width inline key for deduplicating validated 11-byte ASCII YouTube video IDs
/// without allocating a `String` per track in `HashSet`.
#[inline]
pub(crate) fn video_id_key(vid: &str) -> Option<[u8; 11]> {
    vid.as_bytes().try_into().ok()
}

/// Idempotently strips YouTube Music's `"VL"` playlist browse prefix so cache keys and
/// API `playlistId` values never alias between `"VLPL..."` and `"PL..."` (BE-09).
#[inline]
pub(crate) fn normalize_playlist_id(mut id: &str) -> &str {
    while let Some(rest) = id.strip_prefix("VL") {
        if rest.is_empty() {
            break;
        }
        id = rest;
    }
    id
}

#[derive(Debug, Clone)]
pub(crate) struct StoredCollection {
    pub(crate) collection: Arc<MusicCollection>,
    pub(crate) save_id: Option<String>,
}

type AnyArc = Arc<dyn Any + Send + Sync>;

pub struct MusicService {
    yt: Arc<InnerTube>,
    cache: Arc<SessionCache<AnyArc>>,
    settled_until: Mutex<Option<Instant>>,
    library_refresh_turn: Arc<AtomicU64>,
}

impl MusicService {
    pub fn new(yt: Arc<InnerTube>) -> Self {
        Self {
            yt,
            cache: Arc::new(SessionCache::new(CACHE_TTL, MAX_CACHED)),
            settled_until: Mutex::new(None),
            library_refresh_turn: Arc::new(AtomicU64::new(0)),
        }
    }

    pub(crate) fn yt(&self) -> &Arc<InnerTube> {
        &self.yt
    }

    pub(crate) fn clear_cache(&self) {
        self.library_refresh_turn.fetch_add(1, Ordering::SeqCst);
        self.cache.clear();
        self.yt.clear_next_cache();
    }

    async fn wait_settled(&self) {
        let wait = {
            let guard = self.settled_until.lock().unwrap_or_else(|e| e.into_inner());
            guard.and_then(|until| until.checked_duration_since(Instant::now()))
        };
        if let Some(dur) = wait {
            tokio::time::sleep(dur).await;
        }
    }

    pub(crate) fn mark_edited(&self) {
        self.cache.bump_gen();
        self.yt.clear_next_cache();
        *self.settled_until.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(Instant::now() + Duration::from_millis(SETTLE_MS));
    }

    pub(crate) fn forget_playlist(&self, playlist_id: &str) {
        let canonical = normalize_playlist_id(playlist_id);
        self.mark_edited();
        self.cache.remove(&format!("playlist:{canonical}"));
    }

    pub(crate) fn forget_library(&self) {
        self.mark_edited();
        self.cache.remove("library");
    }

    pub(crate) fn forget_shelves(&self) {
        self.cache.retain_keys(|k| {
            !(k == "home"
                || k.starts_with("home:")
                || k.starts_with("home_more:")
                || k.starts_with("search:")
                || k.starts_with("artist:")
                || k.starts_with("browse:")
                || k.starts_with("related:"))
        });
    }

    pub(crate) fn patch_artist<F>(&self, id: &str, f: F)
    where
        F: FnOnce(&mut MusicArtist),
    {
        let canonical = normalize_artist_browse_id(id).unwrap_or(id);
        self.cache
            .patch_typed::<MusicArtist>(&format!("artist:{canonical}"), f);
    }

    pub(crate) fn patch_playlist<F>(&self, playlist_id: &str, f: F)
    where
        F: FnOnce(&mut MusicCollection),
    {
        self.patch_collection(CollectionKind::Playlist, playlist_id, f);
    }

    pub(crate) fn patch_collection<F>(&self, kind: CollectionKind, id: &str, f: F)
    where
        F: FnOnce(&mut MusicCollection),
    {
        let key = match kind {
            CollectionKind::Album => format!("album:{id}"),
            CollectionKind::Playlist => format!("playlist:{}", normalize_playlist_id(id)),
        };
        self.cache
            .patch_typed::<StoredCollection>(&key, |stored| f(Arc::make_mut(&mut stored.collection)));
    }

    pub(crate) fn patch_library<F>(&self, f: F)
    where
        F: FnOnce(&mut MusicLibrary),
    {
        self.cache.patch_typed::<MusicLibrary>("library", f);
    }

    pub(crate) fn add_library_playlist(&self, id: String, title: String) {
        self.patch_library(|lib| {
            let at = if lib
                .playlists
                .first()
                .is_some_and(|p| p.id == LIKED_PLAYLIST_ID)
            {
                1
            } else {
                0
            };
            let created = LibraryPlaylist {
                kind: MusicLinkKind::Playlist,
                id,
                title,
                subtitle: String::new(),
                thumbnail: None,
                editable: true,
            };
            lib.playlists.insert(at.min(lib.playlists.len()), created);
        });
    }

    pub(crate) fn refresh_library(&self, session: &Arc<SessionContext>) {
        self.mark_edited();
        let session = Arc::clone(session);
        let turn = self.library_refresh_turn.fetch_add(1, Ordering::SeqCst) + 1;
        let yt = self.yt.clone();
        let cache = self.cache.clone();
        let turn_counter = self.library_refresh_turn.clone();

        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(SETTLE_MS)).await;
            if turn_counter.load(Ordering::SeqCst) != turn {
                return;
            }
            let sid = session.session_id;
            if !cache.contains_for_session(sid, "library") || yt.guard(&session).is_err() {
                return;
            }
            let result = load_library_raw(&yt, &session).await;
            let Ok(_current) = yt.guard(&session) else { return };
            if turn_counter.load(Ordering::SeqCst) != turn {
                return;
            }
            match result {
                Ok(lib) => cache.insert_for_session(sid, "library".to_string(), Arc::new(lib)),
                Err(_) => cache.remove_for_session(sid, "library"),
            }
        });
    }

    pub(crate) async fn fetch_home(&self, params: &str) -> AppResult<Arc<MusicHome>> {
        let session = self.yt.authenticated().await?;
        let key = if params.is_empty() {
            "home".to_string()
        } else {
            format!("home:{params}")
        };
        self.cache
            .get_or_load_typed(session.session_id, &key, || async {
                self.wait_settled().await;

                let mut body = json!({ "browseId": "FEmusic_home" });
                if !params.is_empty() {
                    body["params"] = Value::String(params.to_string());
                }
                let page = self
                    .yt
                    .execute_for(&session, ClientKind::YtMusic, "/browse", body)
                    .await?;

                let chips = parse_home_chips(&page, params);
                let (first_sections, continuation) = extract_first_section_list(&page);
                let shelves = shelves_of(first_sections);
                let continuation = continuation
                    .or_else(|| extract_section_list_continuation(&page))
                    .filter(|t| is_continuation_token(t));

                Ok((
                    Arc::new(MusicHome {
                        shelves,
                        chips,
                        continuation,
                    }),
                    true,
                ))
            })
            .await
    }

    pub(crate) async fn fetch_home_more(&self, token: &str) -> AppResult<Arc<MusicHome>> {
        if !is_continuation_token(token) {
            return Err(AppError::user(BAD_REQUEST));
        }
        let session = self.yt.authenticated().await?;
        let key = format!("home_more:{token}");
        self.cache
            .get_or_load_typed(session.session_id, &key, || async {
                self.wait_settled().await;

                let page = self
                    .yt
                    .execute_for(
                        &session,
                        ClientKind::YtMusic,
                        "/browse",
                        json!({ "continuation": token }),
                    )
                    .await?;

                let (sections, next_cont) = extract_section_list_continuation_page(&page);
                let shelves = shelves_of(sections);
                let continuation = next_cont
                    .or_else(|| extract_section_list_continuation(&page))
                    .filter(|t| t != token && is_continuation_token(t));

                Ok((
                    Arc::new(MusicHome {
                        shelves,
                        chips: Vec::new(),
                        continuation,
                    }),
                    true,
                ))
            })
            .await
    }

    pub(crate) async fn fetch_search_suggestions(&self, input: &str) -> AppResult<SearchSuggestions> {
        let data = self
            .yt
            .execute(
                ClientKind::YtMusic,
                "/music/get_search_suggestions",
                json!({ "input": input }),
            )
            .await?;
        Ok(parse_search_suggestions(&data))
    }

    pub(crate) async fn search_music(&self, query: &str) -> AppResult<Arc<MusicSearch>> {
        if !self.yt.is_logged_in() {
            return Ok(Arc::new(MusicSearch::default()));
        }
        let key = format!("search:{query}");
        let sid = self.yt.session_id().await?;
        self.cache
            .get_or_load_typed(sid, &key, || async {
                self.wait_settled().await;

                if !self.yt.is_logged_in() {
                    return Ok((Arc::new(MusicSearch::default()), false));
                }

                let (r_top, r_videos, r_artists, r_albums, r_playlists) = tokio::join!(
                    search_top_result(&self.yt, query),
                    search_music_videos(&self.yt, query),
                    search_music_kind(&self.yt, query, MusicLinkKind::Artist, "EgWKAQIgAQ%3D%3D"),
                    search_music_kind(&self.yt, query, MusicLinkKind::Album, "EgWKAQIYAQ%3D%3D"),
                    search_music_kind(&self.yt, query, MusicLinkKind::Playlist, "EgWKAQIoAQ%3D%3D"),
                );

                combine_search_results(r_top, r_videos, r_artists, r_albums, r_playlists)
            })
            .await
    }

    async fn fetch_stored_album(&self, session: &SessionContext, id: &str) -> AppResult<Arc<StoredCollection>> {
        let key = format!("album:{id}");
        let stored = self.cache
            .get_or_load_typed(session.session_id, &key, || async {
                self.wait_settled().await;

                if !is_album_browse_id(id) {
                    return Err(AppError::user("앨범을 불러올 수 없습니다."));
                }

                let bytes = self
                    .yt
                    .execute_bytes_for(session, ClientKind::YtMusic, "/browse", json!({ "browseId": id }))
                    .await?;
                let parsed = parse_collection_browse_bytes(&bytes, false)?;
                let header_node = parsed.header_node();
                let header = parse_collection_header(header_node);
                let (save_id, saved) = parse_save_of(header_node);
                let (radio_id, radio_params) = parse_collection_radio(header_node);
                let tracks = parsed.into_tracks(&header.artist);

                let stored = Arc::new(StoredCollection {
                    collection: Arc::new(MusicCollection {
                        kind: CollectionKind::Album,
                        id: id.to_string(),
                        title: header.title,
                        subtitle: header.subtitle,
                        description: header.description,
                        artist: header.artist,
                        artist_runs: header.artist_runs,
                        thumbnail: header.thumbnail,
                        tracks,
                        playlist_progress: None,
                        editable: false,
                        saved,
                        privacy: None,
                        radio_id,
                        radio_params,
                    }),
                    save_id,
                });

                Ok((stored, true))
            })
            .await?;
        self.yt.guard(session)?;
        Ok(stored)
    }

    async fn fetch_stored_playlist(&self, session: &SessionContext, id: &str) -> AppResult<Arc<StoredCollection>> {
        let canonical = normalize_playlist_id(id);
        let key = format!("playlist:{canonical}");
        let stored = self.cache
            .get_or_load_typed(session.session_id, &key, || async {
                self.wait_settled().await;

                let browse_id = format!("VL{canonical}");
                let bytes = self
                    .yt
                    .execute_bytes_for(
                        session,
                        ClientKind::YtMusic,
                        "/browse",
                        json!({ "browseId": browse_id }),
                    )
                    .await?;
                let parsed = parse_collection_browse_bytes(&bytes, true)?;

                let editable = parsed.editable;
                let header_node = parsed.header_node();
                let header = parse_collection_header(header_node);
                if header.title.is_empty() {
                    return Err(AppError::user("플레이리스트를 불러올 수 없습니다."));
                }
                let (save_id, saved) = parse_save_of(header_node);
                let (radio_id, radio_params) = parse_collection_radio(header_node);
                let privacy = if editable {
                    parsed.privacy.or_else(|| {
                        header
                            .subtitle
                            .split('·')
                            .find_map(PlaylistPrivacy::parse_str)
                    })
                } else {
                    None
                };

                let (tracks, continuation) = parsed.into_playlist_parts();
                let progress = continuation.map(|token| PlaylistProgress {
                    token,
                    retry: false,
                    visited: HashSet::new(),
                    paging: Default::default(),
                    empty_pages: 0,
                });

                let mut collection = MusicCollection {
                    kind: CollectionKind::Playlist,
                    id: canonical.to_string(),
                    title: header.title,
                    subtitle: header.subtitle,
                    description: header.description,
                    artist: header.artist,
                    artist_runs: header.artist_runs,
                    thumbnail: header.thumbnail,
                    tracks,
                    playlist_progress: progress,
                    editable,
                    saved,
                    privacy,
                    radio_id,
                    radio_params,
                };
                sort_chart_tracks(&mut collection);
                let stored = Arc::new(StoredCollection { collection: Arc::new(collection), save_id });

                Ok((stored, true))
            })
            .await?;
        self.yt.guard(session)?;
        Ok(stored)
    }

    pub(crate) async fn fetch_album(&self, id: &str) -> AppResult<Arc<MusicCollection>> {
        let session = self.yt.get_context().await?;
        Ok(Arc::clone(&self.fetch_stored_album(&session, id).await?.collection))
    }

    pub(crate) async fn playlist_page(&self, id: &str, mode: PlaylistLoad) -> AppResult<Arc<MusicCollection>> {
        let session = self.yt.get_context().await?;
        self.playlist_page_for(&session, id, mode).await
    }

    async fn playlist_page_for(
        &self,
        session: &SessionContext,
        id: &str,
        mode: PlaylistLoad,
    ) -> AppResult<Arc<MusicCollection>> {
        let initial = self.fetch_stored_playlist(session, id).await?;
        if mode == PlaylistLoad::First {
            return Ok(Arc::clone(&initial.collection));
        }
        let Some(cursor) = &initial.collection.playlist_progress else {
            return Ok(Arc::clone(&initial.collection));
        };
        // Scroll and playback can request the same continuation concurrently.
        let _guard = cursor.paging.lock().await;
        let base = self.fetch_stored_playlist(session, id).await?;
        if base.collection.playlist_progress.is_none()
            || matches!(mode, PlaylistLoad::Next(visible) if base.collection.tracks.len() > visible)
        {
            return Ok(Arc::clone(&base.collection));
        }
        let mut updated = (*base.collection).clone();
        while let Some(cursor) = &updated.playlist_progress {
            let bytes = self.yt
                .execute_bytes_for(session, ClientKind::YtMusic, "/browse", json!({ "continuation": cursor.token }))
                .await;
            self.yt.guard(session)?;
            if !append_playlist_page(&mut updated.playlist_progress, &mut updated.tracks, bytes)
                // If the cache expired while reading, catch up before replacing visible rows.
                || matches!(mode, PlaylistLoad::Next(visible) if updated.tracks.len() > visible)
            {
                break;
            }
        }
        sort_chart_tracks(&mut updated);
        let _current = self.yt.guard(session)?;
        let updated = Arc::new(updated);
        let key = format!("playlist:{}", base.collection.id);
        // Never replace a concurrent edit, a refreshed playlist or a different account's data.
        self.cache.patch_typed::<StoredCollection>(&key, |current| {
            if Arc::ptr_eq(&current.collection, &base.collection) {
                current.collection = Arc::clone(&updated);
            }
        });
        Ok(updated)
    }

    pub(crate) async fn fetch_playlist(&self, id: &str) -> AppResult<Arc<MusicCollection>> {
        let session = self.yt.get_context().await?;
        self.fetch_playlist_for(&session, id).await
    }

    pub(crate) async fn fetch_playlist_for(
        &self,
        session: &SessionContext,
        id: &str,
    ) -> AppResult<Arc<MusicCollection>> {
        let collection = self.playlist_page_for(session, id, PlaylistLoad::All).await?;
        if collection.playlist_progress.is_some() {
            return Err(AppError::user("일부 곡을 불러오지 못했습니다. 플레이리스트에서 다시 시도하세요."));
        }
        Ok(collection)
    }

    pub(crate) async fn fetch_save_target(
        &self,
        session: &SessionContext,
        kind: CollectionKind,
        id: &str,
    ) -> AppResult<Arc<StoredCollection>> {
        match kind {
            CollectionKind::Album => self.fetch_stored_album(session, id).await,
            CollectionKind::Playlist => self.fetch_stored_playlist(session, id).await,
        }
    }

    pub(crate) async fn fetch_artist(&self, id: &str) -> AppResult<Arc<MusicArtist>> {
        let Some(id) = normalize_artist_browse_id(id) else {
            return Err(AppError::user("아티스트를 불러올 수 없습니다."));
        };
        let key = format!("artist:{id}");
        let session = self.yt.get_context().await?;
        self.cache
            .get_or_load_typed(session.session_id, &key, || async {
                self.wait_settled().await;

                let data = self
                    .yt
                    .execute_for(&session, ClientKind::YtMusic, "/browse", json!({ "browseId": id }))
                    .await?;

                let raw_header = data
                    .get("header")
                    .and_then(Value::as_object)
                    .and_then(|m| m.values().next());

                let name = runs_text(raw_header.and_then(|h| h.get("title")));
                let thumbnail = raw_header.and_then(|h| {
                    pick_thumbnail_from_node(h.get("foregroundThumbnail"), COVER_THUMBNAIL_PX)
                        .or_else(|| pick_thumbnail_from_node(h.get("thumbnail"), COVER_THUMBNAIL_PX))
                });

                let sub_renderer = raw_header
                    .and_then(|h| h.get("subscriptionButton"))
                    .and_then(|b| b.get("subscribeButtonRenderer"));
                let subscribers =
                    runs_text(sub_renderer.and_then(|r| r.get("longSubscriberCountText")));
                let subscribed = sub_renderer
                    .and_then(|r| r.get("subscribed"))
                    .and_then(Value::as_bool);
                let monthly_listeners =
                    runs_text(raw_header.and_then(|h| h.get("monthlyListenerCount")));
                let (shuffle_id, shuffle_params) =
                    parse_artist_header_button(raw_header, "playButton");
                let (mut radio_id, mut radio_params) =
                    parse_artist_header_button(raw_header, "startRadioButton");
                if radio_id.is_none() {
                    let (menu_radio_id, menu_radio_params) = parse_collection_radio(raw_header);
                    radio_id = menu_radio_id;
                    radio_params = menu_radio_params;
                }

                let sections = extract_section_list_contents(&data);
                let mut description = runs_text(raw_header.and_then(|h| h.get("description")));
                if description.is_empty() {
                    for section in sections {
                        if let Some(desc_shelf) = section.get("musicDescriptionShelfRenderer") {
                            let text = runs_text(desc_shelf.get("description"));
                            if !text.is_empty() {
                                description = text;
                                break;
                            }
                        }
                    }
                }
                let mut songs = Vec::new();
                let mut seen = HashSet::new();
                let mut songs_more: Option<ShelfMore> = None;
                for section in sections {
                    if let Some(shelf) = section.get("musicShelfRenderer") {
                        if let Some(contents) = shelf.get("contents").and_then(Value::as_array) {
                            collect_tracks(&mut songs, &mut seen, contents, "");
                        }
                        if songs_more.is_none() {
                            let ep = shelf
                                .get("bottomEndpoint")
                                .and_then(|e| e.get("browseEndpoint"))
                                .or_else(|| {
                                    shelf
                                        .get("title")
                                        .and_then(|t| t.get("runs"))
                                        .and_then(Value::as_array)
                                        .and_then(|runs| {
                                            runs.iter().find_map(|r| {
                                                r.get("navigationEndpoint")
                                                    .and_then(|n| n.get("browseEndpoint"))
                                            })
                                        })
                                });
                            songs_more = more_of(ep);
                        }
                    }
                }
                let shelves = shelves_of(sections);

                let artist = Arc::new(MusicArtist {
                    id: id.to_string(),
                    name,
                    thumbnail,
                    subscribers,
                    monthly_listeners,
                    subscribed,
                    description,
                    shuffle_id,
                    shuffle_params,
                    radio_id,
                    radio_params,
                    songs,
                    songs_more,
                    shelves,
                });

                Ok((artist, true))
            })
            .await
    }

    pub(crate) async fn fetch_browse(&self, id: &str, params: &str) -> AppResult<Arc<MusicBrowse>> {
        let key = format!("browse:{id}:{params}");
        let session = self.yt.get_context().await?;
        self.cache
            .get_or_load_typed(session.session_id, &key, || async {
                self.wait_settled().await;

                let mut body = json!({ "browseId": id });
                if !params.is_empty() {
                    body["params"] = Value::String(params.to_string());
                }
                let data = self.yt.execute_for(&session, ClientKind::YtMusic, "/browse", body).await?;

                let header_title = runs_text(
                    data.get("header")
                        .and_then(|h| h.get("musicHeaderRenderer"))
                        .and_then(|r| r.get("title")),
                );

                let chosen = find_first_matching(&data, "chipCloudChipRenderer", &|c| {
                    c.get("isSelected").and_then(Value::as_bool) == Some(true)
                })
                .map(|c| runs_text(c.get("text")))
                .unwrap_or_default();

                let sections = extract_section_list_contents(&data);
                let mut shelves = Vec::new();
                for section in sections {
                    if let Some(grid) = section.get("gridRenderer") {
                        let mut cards = Vec::new();
                        let mut seen = HashSet::new();
                        for_each_listed_page(&self.yt, &session, grid, true, |items| {
                            collect_cards(&mut cards, &mut seen, items);
                        })
                        .await?;
                        let title = runs_text(
                            grid.get("header")
                                .and_then(|h| h.get("gridHeaderRenderer"))
                                .and_then(|r| r.get("title")),
                        );
                        if !cards.is_empty() {
                            shelves.push(MusicShelf {
                                title: if title.is_empty() {
                                    chosen.clone()
                                } else {
                                    title
                                },
                                cards,
                                more: None,
                                grid: true,
                            });
                        }
                    } else {
                        shelves.extend(shelves_of(std::slice::from_ref(section)));
                    }
                }

                let browse = Arc::new(MusicBrowse {
                    title: header_title,
                    shelves,
                });

                Ok((browse, true))
            })
            .await
    }

    pub(crate) async fn fetch_library(&self) -> AppResult<Arc<MusicLibrary>> {
        let session = self.yt.authenticated().await?;
        let library = self.cache
            .get_or_load_typed(session.session_id, "library", || async {
                self.wait_settled().await;
                let lib = load_library_raw(&self.yt, &session).await?;
                Ok((Arc::new(lib), true))
            })
            .await?;
        self.yt.guard(&session)?;
        Ok(library)
    }

    pub(crate) async fn fetch_up_next(&self, video_id: &str) -> AppResult<Vec<Track>> {
        if !self.yt.is_logged_in() {
            return Ok(Vec::new());
        }
        let session = self.yt.authenticated().await?;
        let next = self.yt.execute_next_video_for(&session, video_id).await?;

        let Some(panel) = find_first(&next, "playlistPanelRenderer") else {
            return Ok(Vec::new());
        };

        let has_playlist_id = panel
            .get("playlistId")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());

        if !has_playlist_id {
            if let Some(ep) = find_first(panel, "automixPreviewVideoRenderer").and_then(|a| {
                a.get("content")
                    .and_then(|c| c.get("automixPlaylistVideoRenderer"))
                    .and_then(|r| r.get("navigationEndpoint"))
                    .and_then(|n| n.get("watchPlaylistEndpoint"))
            }) {
                let mut payload = json!({ "videoId": video_id });
                if let Some(pid) = ep.get("playlistId").and_then(Value::as_str) {
                    payload["playlistId"] = Value::String(pid.to_string());
                }
                if let Some(params) = ep.get("params").and_then(Value::as_str) {
                    payload["params"] = Value::String(params.to_string());
                }
                let bytes = self
                    .yt
                    .execute_bytes_for(&session, ClientKind::YtMusic, "/next", payload)
                    .await?;
                if let Some(tracks) = parse_panel_tracks_bytes(&bytes, Some(video_id))? {
                    return Ok(tracks);
                }
            }
        }

        Ok(parse_panel_tracks(panel, Some(video_id)))
    }

    pub(crate) async fn fetch_related(&self, video_id: &str) -> AppResult<Arc<Vec<MusicShelf>>> {
        let key = format!("related:{video_id}");
        let session = self.yt.get_context().await?;
        self.cache
            .get_or_load_typed(session.session_id, &key, || async {
                let next = self.yt.execute_next_video_for(&session, video_id).await?;

                fn related_tab_browse_id(tab: &Value) -> Option<&str> {
                    let ep = tab.get("endpoint")?.get("browseEndpoint")?;
                    let pt = browse_page_type(ep)?;
                    let bid = ep.get("browseId")?.as_str()?;
                    if pt == "MUSIC_PAGE_TYPE_TRACK_RELATED" && is_music_id(bid) {
                        Some(bid)
                    } else {
                        None
                    }
                }

                // Direct path avoids scanning all playlistPanelVideoRenderer entries in `/next`.
                let related_id = next
                    .pointer("/contents/singleColumnMusicWatchNextResultsRenderer/tabbedRenderer/watchNextTabbedResultsRenderer/tabs")
                    .and_then(Value::as_array)
                    .and_then(|tabs| {
                        tabs.iter()
                            .filter_map(|t| t.get("tabRenderer"))
                            .find_map(related_tab_browse_id)
                    })
                    .or_else(|| {
                        find_first_matching(&next, "tabRenderer", &|tab| {
                            related_tab_browse_id(tab).is_some()
                        })
                        .and_then(related_tab_browse_id)
                    })
                    .map(str::to_string);

                let Some(browse_id) = related_id else {
                    return Ok((Arc::new(Vec::new()), false));
                };
                let data = self
                    .yt
                    .execute_for(
                        &session,
                        ClientKind::YtMusic,
                        "/browse",
                        json!({ "browseId": browse_id }),
                    )
                    .await?;
                let sections = extract_section_list_contents(&data);
                let shelves = shelves_of(sections);

                Ok((Arc::new(shelves), true))
            })
            .await
    }

    pub(crate) async fn fetch_radio(&self, playlist_id: &str, params: &str) -> AppResult<Vec<Track>> {
        let mut body = json!({ "playlistId": playlist_id });
        if !params.is_empty() {
            body["params"] = Value::String(params.to_string());
        }
        let bytes = self
            .yt
            .execute_bytes(ClientKind::YtMusic, "/next", body)
            .await?;
        Ok(parse_panel_tracks_bytes(&bytes, None)?.unwrap_or_default())
    }

    pub(crate) async fn fetch_track_menu(&self, video_id: &str) -> AppResult<TrackMenuInfo> {
        let session = self.yt.get_context().await?;
        let logged_in = self.yt.is_logged_in();
        if logged_in {
            self.wait_settled().await;
        }
        // B6: reuse session-scoped `execute_next_video` cache (invalidated by `mark_edited`/`set_liked`).
        let data = self.yt.execute_next_video_for(&session, video_id).await?;
        Ok(parse_track_menu(&data, video_id, logged_in))
    }

    pub(crate) async fn fetch_history(&self) -> AppResult<Vec<HistorySection>> {
        let session = self.yt.authenticated().await?;
        self.wait_settled().await;
        let data = self
            .yt
            .execute_for(
                &session,
                ClientKind::YtMusic,
                "/browse",
                json!({ "browseId": "FEmusic_history" }),
            )
            .await?;

        let mut shelves = Vec::new();
        find_all(&data, "musicShelfRenderer", &mut shelves);

        let mut sections = Vec::new();
        for shelf in shelves {
            let mut tracks = Vec::new();
            let mut seen: HashSet<[u8; 11]> = HashSet::new();
            if let Some(contents) = shelf.get("contents").and_then(Value::as_array) {
                tracks.reserve(contents.len());
                seen.reserve(contents.len());
                for row in contents {
                    let Some(item) = row.get("musicResponsiveListItemRenderer") else {
                        continue;
                    };
                    let Some(track) = track_of_row(item, "") else {
                        continue;
                    };
                    if let Some(key) = video_id_key(&track.video_id) {
                        if !seen.insert(key) {
                            continue;
                        }
                    }
                    let remove_token = find_remove_from_history_token(item);
                    tracks.push(HistoryTrack {
                        track,
                        remove_token,
                    });
                }
            }
            let title = runs_text(shelf.get("title"));
            if !title.is_empty() && !tracks.is_empty() {
                sections.push(HistorySection { title, tracks });
            }
        }

        Ok(sections)
    }
}

// ---------------------------------------------------------------------------
// Single-pass borrowed typed serde fast paths for heavy /browse & /next payloads (A5)
// ---------------------------------------------------------------------------

macro_rules! raw_struct {
    ($($name:ident { $($field:ident : $ty:ty),* $(,)? })*) => {
        $(
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct $name<'a> {
                $(#[serde(borrow, default)] $field: $ty,)*
            }
        )*
    };
}

macro_rules! ignore_json_scalars {
    () => {
        fn visit_bool<E>(self, _: bool) -> Result<(), E> { Ok(()) }
        fn visit_i64<E>(self, _: i64) -> Result<(), E> { Ok(()) }
        fn visit_u64<E>(self, _: u64) -> Result<(), E> { Ok(()) }
        fn visit_f64<E>(self, _: f64) -> Result<(), E> { Ok(()) }
        fn visit_str<E>(self, _: &str) -> Result<(), E> { Ok(()) }
        fn visit_none<E>(self) -> Result<(), E> { Ok(()) }
        fn visit_unit<E>(self) -> Result<(), E> { Ok(()) }
    };
}

raw_struct! {
    RawWatchMusicConfig { music_video_type: Option<Cow<'a, str>> }
    RawWatchMusicSupported { watch_endpoint_music_config: Option<RawWatchMusicConfig<'a>> }
    RawWatchEndpoint { video_id: Option<Cow<'a, str>>, watch_endpoint_music_supported_configs: Option<RawWatchMusicSupported<'a>> }
    RawBrowseMusicConfig { page_type: Option<Cow<'a, str>> }
    RawBrowseMusicSupported { browse_endpoint_context_music_config: Option<RawBrowseMusicConfig<'a>> }
    RawBrowseEndpoint { browse_endpoint_context_supported_configs: Option<RawBrowseMusicSupported<'a>> }
    RawNavEndpoint { watch_endpoint: Option<RawWatchEndpoint<'a>>, browse_endpoint: Option<RawBrowseEndpoint<'a>> }
    RawTextRun { text: Cow<'a, str>, navigation_endpoint: Option<RawNavEndpoint<'a>> }
    RawText { simple_text: Option<Cow<'a, str>>, runs: Vec<RawTextRun<'a>> }
    RawColInner { text: Option<RawText<'a>> }
    RawFlexCol { music_responsive_list_item_flex_column_renderer: Option<RawColInner<'a>> }
    RawFixedCol { music_responsive_list_item_fixed_column_renderer: Option<RawColInner<'a>> }
    RawPlayBtn { play_navigation_endpoint: Option<RawNavEndpoint<'a>> }
    RawOverlayContent { music_play_button_renderer: Option<RawPlayBtn<'a>> }
    RawOverlayRenderer { content: Option<RawOverlayContent<'a>> }
    RawOverlay { music_item_thumbnail_overlay_renderer: Option<RawOverlayRenderer<'a>> }
    RawPlaylistItemData { video_id: Option<Cow<'a, str>>, playlist_set_video_id: Option<Cow<'a, str>> }
    RawEditAction { set_video_id: Option<Cow<'a, str>>, removed_video_id: Option<Cow<'a, str>> }
    RawPlaylistEdit { actions: Vec<RawEditAction<'a>> }
    RawServiceEndpoint { playlist_edit_endpoint: Option<RawPlaylistEdit<'a>> }
    RawMenuService { service_endpoint: Option<RawServiceEndpoint<'a>> }
    RawMenuItem { menu_service_item_renderer: Option<RawMenuService<'a>> }
    RawMenuRenderer { items: Vec<RawMenuItem<'a>> }
    RawRowMenu { menu_renderer: Option<RawMenuRenderer<'a>> }
    RawIcon { icon_type: Option<Cow<'a, str>> }
    RawCustomIndexInner { text: Option<RawText<'a>>, icon: Option<RawIcon<'a>> }
    RawCustomIndexCol { music_custom_index_column_renderer: Option<RawCustomIndexInner<'a>> }
    RawTrackRow {
        flex_columns: Vec<RawFlexCol<'a>>,
        fixed_columns: Vec<RawFixedCol<'a>>,
        overlay: Option<RawOverlay<'a>>,
        playlist_item_data: Option<RawPlaylistItemData<'a>>,
        menu: Option<RawRowMenu<'a>>,
        custom_index_column: Option<RawCustomIndexCol<'a>>,
    }
    RawContCmd { token: Option<Cow<'a, str>> }
    RawInnerCont { continuation_command: Option<RawContCmd<'a>> }
    RawCmdExec { commands: Vec<RawContEndpoint<'a>> }
    RawContEndpoint {
        continuation_command: Option<RawContCmd<'a>>,
        innertube_command: Option<RawInnerCont<'a>>,
        command_executor_command: Option<RawCmdExec<'a>>,
    }
    RawContItem { continuation_endpoint: Option<RawContEndpoint<'a>> }
    RawNextContData { continuation: Option<Cow<'a, str>> }
    RawContWrapper { next_continuation_data: Option<RawNextContData<'a>> }
    RawShelfItem {
        music_responsive_list_item_renderer: Option<RawTrackRow<'a>>,
        continuation_item_renderer: Option<RawContItem<'a>>,
    }
    RawTrackShelf { contents: Vec<RawShelfItem<'a>>, items: Vec<RawShelfItem<'a>>, continuations: Vec<RawContWrapper<'a>> }
    RawContContents {
        music_playlist_shelf_continuation: Option<RawTrackShelf<'a>>,
        music_shelf_continuation: Option<RawTrackShelf<'a>>,
        grid_continuation: Option<RawTrackShelf<'a>>,
        section_list_continuation: Option<RawTrackShelf<'a>>,
    }
    RawAppendAction { continuation_items: Vec<RawShelfItem<'a>> }
    RawResponseAction { append_continuation_items_action: Option<RawAppendAction<'a>> }
    RawContinuationPage { continuation_contents: Option<RawContContents<'a>>, on_response_received_actions: Vec<RawResponseAction<'a>> }
    RawEditHeaderInner { privacy: Option<Cow<'a, str>> }
    RawEditHeader { music_playlist_edit_header_renderer: Option<RawEditHeaderInner<'a>> }
    RawPanelVideo {
        video_id: Option<Cow<'a, str>>,
        title: Option<RawText<'a>>,
        long_byline_text: Option<RawText<'a>>,
        short_byline_text: Option<RawText<'a>>,
        length_text: Option<RawText<'a>>,
        navigation_endpoint: Option<RawNavEndpoint<'a>>,
    }
    RawPanelPrimary { playlist_panel_video_renderer: Option<RawPanelVideo<'a>> }
    RawPanelWrapper { primary_renderer: Option<RawPanelPrimary<'a>> }
    RawPanelItem {
        playlist_panel_video_wrapper_renderer: Option<RawPanelWrapper<'a>>,
        playlist_panel_video_renderer: Option<RawPanelVideo<'a>>,
    }
    RawPanel { contents: Vec<RawPanelItem<'a>> }
}

impl RawWatchEndpoint<'_> {
    fn art_track(&self) -> Option<bool> {
        let vtype = self
            .watch_endpoint_music_supported_configs
            .as_ref()?
            .watch_endpoint_music_config
            .as_ref()?
            .music_video_type
            .as_deref()?;
        Some(vtype == "MUSIC_VIDEO_TYPE_ATV")
    }
}

impl RawText<'_> {
    fn as_cow(&self) -> Cow<'_, str> {
        if let Some(ref s) = self.simple_text {
            return Cow::Borrowed(s.as_ref());
        }
        match self.runs.as_slice() {
            [] => Cow::Borrowed(""),
            [one] => Cow::Borrowed(one.text.as_ref()),
            runs => {
                let mut out = String::with_capacity(runs.iter().map(|r| r.text.len()).sum());
                for run in runs {
                    out.push_str(&run.text);
                }
                Cow::Owned(out)
            }
        }
    }

    fn to_owned_string(&self) -> String {
        self.as_cow().into_owned()
    }
}

impl RawRowMenu<'_> {
    fn entry_id(&self, video_id: &str) -> Option<&str> {
        self.menu_renderer.as_ref()?.items.iter().find_map(|item| {
            let endpoint = item.menu_service_item_renderer.as_ref()?.service_endpoint.as_ref()?;
            endpoint.playlist_edit_endpoint.as_ref()?.actions.iter().find_map(|action| {
                if action.removed_video_id.as_deref()? != video_id {
                    return None;
                }
                action.set_video_id.as_deref().filter(|id| is_continuation_token(id))
            })
        })
    }
}

impl RawTrackRow<'_> {
    fn into_track(self, fallback_artist: &str) -> Option<Track> {
        let title_col = self
            .flex_columns
            .first()
            .and_then(|c| c.music_responsive_list_item_flex_column_renderer.as_ref())
            .and_then(|r| r.text.as_ref());
        let title = title_col.map(RawText::to_owned_string).unwrap_or_default();
        if title.is_empty() {
            return None;
        }

        let overlay_watch = self
            .overlay
            .as_ref()
            .and_then(|o| o.music_item_thumbnail_overlay_renderer.as_ref())
            .and_then(|r| r.content.as_ref())
            .and_then(|c| c.music_play_button_renderer.as_ref())
            .and_then(|b| b.play_navigation_endpoint.as_ref())
            .and_then(|n| n.watch_endpoint.as_ref());
        let title_watch = title_col.and_then(|t| {
            t.runs
                .iter()
                .find_map(|r| r.navigation_endpoint.as_ref()?.watch_endpoint.as_ref())
        });

        let video_id = self
            .playlist_item_data
            .as_ref()
            .and_then(|p| p.video_id.as_deref())
            .or_else(|| overlay_watch.and_then(|w| w.video_id.as_deref()))
            .or_else(|| title_watch.and_then(|w| w.video_id.as_deref()))?;
        if !is_video_id(video_id) {
            return None;
        }

        let col1_runs = self
            .flex_columns
            .get(1)
            .and_then(|c| c.music_responsive_list_item_flex_column_renderer.as_ref())
            .and_then(|r| r.text.as_ref())
            .map(|t| t.runs.as_slice());
        let mut artist = col1_runs
            .map(|runs| {
                extract_artists_from_iter(runs.iter().map(|r| {
                    let is_artist = r
                        .navigation_endpoint
                        .as_ref()
                        .and_then(|n| n.browse_endpoint.as_ref())
                        .and_then(|b| b.browse_endpoint_context_supported_configs.as_ref())
                        .and_then(|s| s.browse_endpoint_context_music_config.as_ref())
                        .and_then(|m| m.page_type.as_deref())
                        == Some("MUSIC_PAGE_TYPE_ARTIST");
                    (r.text.as_ref(), is_artist)
                }))
            })
            .unwrap_or_default();
        if artist.is_empty() {
            artist = fallback_artist.to_string();
        }

        let mut duration_sec = self.fixed_columns.iter().find_map(|c| {
            let text = c
                .music_responsive_list_item_fixed_column_renderer
                .as_ref()?
                .text
                .as_ref()?
                .as_cow();
            parse_duration_seconds(&text)
        });
        if duration_sec.is_none() {
            if let Some(runs) = col1_runs {
                duration_sec = runs.iter().rev().find_map(|r| parse_duration_seconds(&r.text));
            }
        }

        let art_track = overlay_watch
            .and_then(RawWatchEndpoint::art_track)
            .or_else(|| title_watch.and_then(RawWatchEndpoint::art_track));

        let plays = self.flex_columns.iter().skip(1).find_map(|c| {
            let text = c
                .music_responsive_list_item_flex_column_renderer
                .as_ref()?
                .text
                .as_ref()?;
            extract_plays_from_raw_text(text)
        });

        let (rank, rank_trend) = match self
            .custom_index_column
            .as_ref()
            .and_then(|c| c.music_custom_index_column_renderer.as_ref())
        {
            Some(col) => {
                let rank = col.text.as_ref().and_then(|t| positive_rank(&t.as_cow()));
                let trend = col
                    .icon
                    .as_ref()
                    .and_then(|i| i.icon_type.as_deref())
                    .and_then(parse_rank_trend);
                (rank, trend)
            }
            None => (None, None),
        };

        Some(Track {
            video_id: video_id.to_string(),
            set_video_id: self.playlist_item_data.as_ref()
                .and_then(|item| item.playlist_set_video_id.as_deref())
                .filter(|id| is_continuation_token(id))
                .or_else(|| self.menu.as_ref()?.entry_id(video_id))
                .map(str::to_owned),
            title,
            artist,
            duration_sec,
            art_track,
            rank,
            rank_trend,
            plays,
        })
    }
}

impl RawContEndpoint<'_> {
    fn extract_token(&self) -> Option<String> {
        if let Some(tok) = self
            .continuation_command
            .as_ref()
            .and_then(|c| c.token.as_deref())
            .or_else(|| {
                self.innertube_command
                    .as_ref()?
                    .continuation_command
                    .as_ref()?
                    .token
                    .as_deref()
            })
            .filter(|s| !s.is_empty())
        {
            return Some(tok.to_string());
        }
        self.command_executor_command
            .as_ref()?
            .commands
            .iter()
            .find_map(Self::extract_token)
    }
}

fn first_raw_continuation(conts: &[RawContWrapper<'_>]) -> Option<String> {
    conts
        .first()?
        .next_continuation_data
        .as_ref()?
        .continuation
        .as_deref()
        .map(str::to_string)
}

fn collect_raw_shelf_items(
    items: Vec<RawShelfItem<'_>>,
    tracks: &mut Vec<Track>,
    fallback_artist: &str,
) -> Option<String> {
    tracks.reserve(items.len());
    let mut item_cont: Option<String> = None;
    for item in items {
        if let Some(row) = item.music_responsive_list_item_renderer {
            if let Some(track) = row.into_track(fallback_artist) {
                tracks.push(track);
            }
        }
        if let Some(tok) = item
            .continuation_item_renderer
            .as_ref()
            .and_then(|ci| ci.continuation_endpoint.as_ref())
            .and_then(RawContEndpoint::extract_token)
        {
            item_cont = Some(tok);
        }
    }
    item_cont
}

/// Keep the cursor on failures. A page with only duplicate rows can still lead to new songs.
fn append_playlist_page(
    progress: &mut Option<PlaylistProgress>,
    tracks: &mut Vec<Track>,
    bytes: AppResult<Vec<u8>>,
) -> bool {
    let Some(cursor) = progress.as_mut() else { return false };
    let before = tracks.len();
    let parsed = bytes.and_then(|data| Ok(parse_playlist_continuation_bytes(&data, tracks)?));
    match parsed {
        Ok((_, Some(next))) if next != cursor.token && !cursor.visited.contains(&next) => {
            // Guard against a stream of empty pages with ever-changing tokens.
            cursor.empty_pages = if tracks.len() == before { cursor.empty_pages + 1 } else { 0 };
            if cursor.empty_pages >= 3 {
                cursor.empty_pages = 0;
                cursor.retry = true;
                return false;
            }
            cursor.visited.insert(std::mem::replace(&mut cursor.token, next));
            cursor.retry = false;
            true
        }
        Ok((_, None)) => {
            *progress = None;
            false
        }
        _ => {
            tracks.truncate(before);
            cursor.retry = true;
            false
        }
    }
}

/// Single-pass zero-DOM deserializer for playlist pagination (`/browse` continuation).
fn parse_playlist_continuation_bytes(
    bytes: &[u8],
    tracks: &mut Vec<Track>,
) -> serde_json::Result<(bool, Option<String>)> {
    let page: RawContinuationPage<'_> = serde_json::from_slice(bytes)?;
    if let Some(cc) = page.continuation_contents {
        for (shelf_opt, use_items) in [
            (cc.music_playlist_shelf_continuation, false),
            (cc.music_shelf_continuation, false),
            (cc.grid_continuation, true),
            (cc.section_list_continuation, false),
        ] {
            if let Some(shelf) = shelf_opt {
                let list = if use_items { shelf.items } else { shelf.contents };
                let had_items = !list.is_empty();
                let header_cont = first_raw_continuation(&shelf.continuations);
                let item_cont = collect_raw_shelf_items(list, tracks, "");
                return Ok((had_items, header_cont.or(item_cont)));
            }
        }
    }
    for action in page.on_response_received_actions {
        if let Some(append) = action.append_continuation_items_action {
            let had_items = !append.continuation_items.is_empty();
            let next = collect_raw_shelf_items(append.continuation_items, tracks, "");
            return Ok((had_items, next));
        }
    }
    Err(serde::de::Error::custom("missing playlist continuation shelf"))
}

#[derive(Default)]
struct ParsedCollectionPage {
    is_playlist: bool,
    editable: bool,
    privacy: Option<PlaylistPrivacy>,
    responsive_header: Option<Value>,
    detail_header: Option<Value>,
    has_playlist_shelf: bool,
    playlist_tracks: Vec<Track>,
    playlist_cont: Option<String>,
    music_rows: Vec<Track>,
    music_tracks: Vec<Track>,
    music_cont: Option<String>,
    section_list_cont: Option<String>,
    top_section_cont: Option<String>,
}

impl ParsedCollectionPage {
    fn new(is_playlist: bool) -> Self {
        Self {
            is_playlist,
            ..Self::default()
        }
    }

    fn header_node(&self) -> Option<&Value> {
        self.responsive_header
            .as_ref()
            .or(self.detail_header.as_ref())
    }

    fn into_tracks(self, fallback_artist: &str) -> Vec<Track> {
        let mut tracks = Vec::with_capacity(self.music_rows.len());
        let mut seen = HashSet::with_capacity(self.music_rows.len());
        for mut track in self.music_rows {
            if track.artist.is_empty() && !fallback_artist.is_empty() {
                track.artist = fallback_artist.to_string();
            }
            if let Some(key) = video_id_key(&track.video_id) {
                if seen.insert(key) {
                    tracks.push(track);
                }
            }
        }
        tracks
    }

    fn into_playlist_parts(self) -> (Vec<Track>, Option<String>) {
        if self.has_playlist_shelf {
            // A parent section can keep paging recommendations after the playlist ends.
            return (self.playlist_tracks, self.playlist_cont);
        }
        (
            self.music_tracks,
            self.music_cont.or(self.top_section_cont).or(self.section_list_cont),
        )
    }
}

struct CollectionBrowseSeed<'a> {
    out: &'a mut ParsedCollectionPage,
    in_section_list: bool,
}

impl<'de> DeserializeSeed<'de> for CollectionBrowseSeed<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for CollectionBrowseSeed<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("InnerTube collection /browse JSON")
    }
    ignore_json_scalars!();

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while seq
            .next_element_seed(CollectionBrowseSeed {
                out: self.out,
                in_section_list: self.in_section_list,
            })?
            .is_some()
        {}
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            match key.as_ref() {
                k if is_innertube_noise_key(k) => {
                    let _ = map.next_value::<IgnoredAny>()?;
                }
                "musicEditablePlaylistDetailHeaderRenderer" => {
                    self.out.editable = true;
                    map.next_value_seed(CollectionBrowseSeed {
                        out: self.out,
                        in_section_list: false,
                    })?;
                }
                "editHeader" if self.out.editable => {
                    let eh: RawEditHeader<'de> = map.next_value()?;
                    if self.out.privacy.is_none() {
                        self.out.privacy = eh
                            .music_playlist_edit_header_renderer
                            .and_then(|r| r.privacy)
                            .and_then(|s| PlaylistPrivacy::parse_str(&s));
                    }
                }
                "musicResponsiveHeaderRenderer" => {
                    if self.out.responsive_header.is_none() {
                        self.out.responsive_header = Some(map.next_value::<Value>()?);
                    } else {
                        let _ = map.next_value::<IgnoredAny>()?;
                    }
                }
                "musicDetailHeaderRenderer" => {
                    if self.out.detail_header.is_none() {
                        self.out.detail_header = Some(map.next_value::<Value>()?);
                    } else {
                        let _ = map.next_value::<IgnoredAny>()?;
                    }
                }
                "musicPlaylistShelfRenderer" if self.out.is_playlist => {
                    self.out.has_playlist_shelf = true;
                    let shelf: RawTrackShelf<'de> = map.next_value()?;
                    let header_cont = first_raw_continuation(&shelf.continuations);
                    let item_cont = collect_raw_shelf_items(
                        shelf.contents,
                        &mut self.out.playlist_tracks,
                        "",
                    );
                    if self.out.playlist_cont.is_none() {
                        self.out.playlist_cont = item_cont.or(header_cont);
                    }
                }
                "musicShelfRenderer" => {
                    let shelf: RawTrackShelf<'de> = map.next_value()?;
                    if self.out.is_playlist {
                        let header_cont = first_raw_continuation(&shelf.continuations);
                        let item_cont = collect_raw_shelf_items(
                            shelf.contents,
                            &mut self.out.music_tracks,
                            "",
                        );
                        if self.out.music_cont.is_none() {
                            self.out.music_cont = item_cont.or(header_cont);
                        }
                    } else {
                        for item in shelf.contents {
                            if let Some(track) = item
                                .music_responsive_list_item_renderer
                                .and_then(|r| r.into_track(""))
                            {
                                self.out.music_rows.push(track);
                            }
                        }
                    }
                }
                "sectionListRenderer" if self.out.is_playlist => {
                    map.next_value_seed(CollectionBrowseSeed {
                        out: self.out,
                        in_section_list: true,
                    })?;
                }
                "continuations" if self.in_section_list => {
                    let conts: Vec<RawContWrapper<'de>> = map.next_value()?;
                    if self.out.section_list_cont.is_none() {
                        self.out.section_list_cont = first_raw_continuation(&conts);
                    }
                }
                "continuationItemRenderer" if self.in_section_list => {
                    let ci: RawContItem<'de> = map.next_value()?;
                    if self.out.section_list_cont.is_none() {
                        self.out.section_list_cont = ci
                            .continuation_endpoint
                            .as_ref()
                            .and_then(RawContEndpoint::extract_token);
                    }
                }
                "sectionListContinuation" if self.out.is_playlist => {
                    let shelf: RawTrackShelf<'de> = map.next_value()?;
                    if self.out.top_section_cont.is_none() {
                        self.out.top_section_cont = first_raw_continuation(&shelf.continuations);
                    }
                }
                _ => {
                    map.next_value_seed(CollectionBrowseSeed {
                        out: self.out,
                        in_section_list: self.in_section_list,
                    })?;
                }
            }
        }
        Ok(())
    }
}

/// Single-pass streaming deserializer for album & playlist Page 1 `/browse` responses.
fn parse_collection_browse_bytes(
    bytes: &[u8],
    is_playlist: bool,
) -> serde_json::Result<ParsedCollectionPage> {
    let mut out = ParsedCollectionPage::new(is_playlist);
    let mut de = serde_json::Deserializer::from_slice(bytes);
    CollectionBrowseSeed {
        out: &mut out,
        in_section_list: false,
    }
    .deserialize(&mut de)?;
    de.end()?;
    Ok(out)
}

fn raw_panel_to_tracks(panel: RawPanel<'_>, exclude_video_id: Option<&str>) -> Vec<Track> {
    let mut tracks = Vec::with_capacity(panel.contents.len());
    let mut seen: HashSet<[u8; 11]> = HashSet::with_capacity(panel.contents.len());
    if let Some(ex) = exclude_video_id.and_then(video_id_key) {
        seen.insert(ex);
    }
    for item in panel.contents {
        let video = item
            .playlist_panel_video_wrapper_renderer
            .and_then(|w| w.primary_renderer)
            .and_then(|p| p.playlist_panel_video_renderer)
            .or(item.playlist_panel_video_renderer);
        let Some(video) = video else { continue };
        let vid = video.video_id.as_deref().unwrap_or("");
        if !is_video_id(vid) {
            continue;
        }
        let title = video.title.as_ref().map(RawText::to_owned_string).unwrap_or_default();
        if title.is_empty() {
            continue;
        }
        let Some(key) = video_id_key(vid) else { continue };
        if !seen.insert(key) {
            continue;
        }
        let artist = video
            .long_byline_text
            .as_ref()
            .map(|lb| join_panel_byline(lb.runs.iter().map(|r| r.text.as_ref())))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                let short = video
                    .short_byline_text
                    .as_ref()
                    .map(RawText::to_owned_string)
                    .unwrap_or_default();
                if short == "N/A" { String::new() } else { short }
            });
        let duration_sec = video
            .length_text
            .as_ref()
            .and_then(|lt| parse_duration_seconds(&lt.as_cow()));
        let art_track = video
            .navigation_endpoint
            .as_ref()
            .and_then(|n| n.watch_endpoint.as_ref())
            .and_then(RawWatchEndpoint::art_track);
        tracks.push(Track {
            video_id: vid.to_string(),
            set_video_id: None,
            title,
            artist,
            duration_sec,
            art_track,
            rank: None,
            rank_trend: None,
            plays: None,
        });
    }
    tracks
}

struct PanelTracksSeed<'a> {
    exclude_video_id: Option<&'a str>,
    found: &'a mut Option<Vec<Track>>,
}

impl<'de> DeserializeSeed<'de> for PanelTracksSeed<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for PanelTracksSeed<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("InnerTube /next JSON")
    }
    ignore_json_scalars!();

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while seq
            .next_element_seed(PanelTracksSeed {
                exclude_video_id: self.exclude_video_id,
                found: self.found,
            })?
            .is_some()
        {}
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(key) = map.next_key::<Cow<'de, str>>()? {
            if self.found.is_some() || is_innertube_noise_key(&key) {
                let _ = map.next_value::<IgnoredAny>()?;
            } else if key == "playlistPanelRenderer" {
                let panel: RawPanel<'de> = map.next_value()?;
                *self.found = Some(raw_panel_to_tracks(panel, self.exclude_video_id));
            } else {
                map.next_value_seed(PanelTracksSeed {
                    exclude_video_id: self.exclude_video_id,
                    found: self.found,
                })?;
            }
        }
        Ok(())
    }
}

/// Single-pass zero-DOM deserializer for `/next` radio & automix panel track lists.
fn parse_panel_tracks_bytes(
    bytes: &[u8],
    exclude_video_id: Option<&str>,
) -> serde_json::Result<Option<Vec<Track>>> {
    let mut found = None;
    let mut de = serde_json::Deserializer::from_slice(bytes);
    PanelTracksSeed {
        exclude_video_id,
        found: &mut found,
    }
    .deserialize(&mut de)?;
    de.end()?;
    Ok(found)
}

fn find_preferred_or_fallback<'a>(
    node: &'a Value,
    primary_key: &str,
    fallback_key: &str,
    fallback: &mut Option<&'a Value>,
) -> Option<&'a Value> {
    match node {
        Value::Array(arr) => arr
            .iter()
            .find_map(|c| find_preferred_or_fallback(c, primary_key, fallback_key, fallback)),
        Value::Object(map) => {
            for (k, child) in map {
                if k == primary_key {
                    return Some(child);
                }
                if k == fallback_key && fallback.is_none() {
                    *fallback = Some(child);
                }
                if let Some(found) =
                    find_preferred_or_fallback(child, primary_key, fallback_key, fallback)
                {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

async fn for_each_library_tab_page<F>(
    yt: &InnerTube,
    session: &SessionContext,
    browse_id: &str,
    mut on_items: F,
) -> AppResult<()>
where
    F: FnMut(&[Value]),
{
    let data = yt
        .execute_for(
            session,
            ClientKind::YtMusic,
            "/browse",
            json!({ "browseId": browse_id }),
        )
        .await?;
    let mut fallback_shelf = None;
    if let Some(grid) =
        find_preferred_or_fallback(&data, "gridRenderer", "musicShelfRenderer", &mut fallback_shelf)
    {
        return for_each_listed_page(yt, session, grid, true, &mut on_items).await;
    }
    if let Some(shelf) = fallback_shelf {
        return for_each_listed_page(yt, session, shelf, false, &mut on_items).await;
    }
    Ok(())
}

async fn load_library_raw(yt: &InnerTube, session: &SessionContext) -> AppResult<MusicLibrary> {
    let load_playlists = async {
        let mut playlists = Vec::new();
        let mut seen = HashSet::new();
        for_each_library_tab_page(yt, session, "FEmusic_liked_playlists", |items| {
            for node in items {
                let Some(card) = card_of(node) else {
                    continue;
                };
                if let MusicCard::Playlist {
                    id,
                    title,
                    subtitle,
                    thumbnail,
                } = card
                {
                    if seen.insert(id.clone()) {
                        playlists.push(LibraryPlaylist {
                            kind: MusicLinkKind::Playlist,
                            id,
                            title,
                            subtitle,
                            thumbnail,
                            editable: owns_playlist(node),
                        });
                    }
                }
            }
        })
        .await?;
        Ok::<Vec<LibraryPlaylist>, AppError>(playlists)
    };
    let load_albums = async {
        let mut albums = Vec::new();
        let mut seen = HashSet::new();
        for_each_library_tab_page(yt, session, "FEmusic_liked_albums", |items| {
            collect_links(&mut albums, &mut seen, items, MusicLinkKind::Album);
        })
        .await?;
        Ok::<Vec<MusicLink>, AppError>(albums)
    };
    let load_artists = async {
        let mut artists = Vec::new();
        let mut seen = HashSet::new();
        for_each_library_tab_page(yt, session, "FEmusic_library_corpus_artists", |items| {
            collect_links(&mut artists, &mut seen, items, MusicLinkKind::Artist);
        })
        .await?;
        Ok::<Vec<MusicLink>, AppError>(artists)
    };

    let (pl_res, al_res, ar_res) = tokio::join!(load_playlists, load_albums, load_artists);
    Ok(MusicLibrary {
        playlists: pl_res?,
        albums: al_res?,
        artists: ar_res?,
    })
}

fn parse_panel_tracks(panel: &Value, exclude_video_id: Option<&str>) -> Vec<Track> {
    let mut tracks = Vec::new();
    let mut seen: HashSet<[u8; 11]> = HashSet::new();
    if let Some(ex) = exclude_video_id.and_then(video_id_key) {
        seen.insert(ex);
    }
    if let Some(contents) = panel.get("contents").and_then(Value::as_array) {
        tracks.reserve(contents.len());
        seen.reserve(contents.len());
        for item in contents {
            let video = item
                .get("playlistPanelVideoWrapperRenderer")
                .and_then(|w| w.get("primaryRenderer"))
                .and_then(|p| p.get("playlistPanelVideoRenderer"))
                .or_else(|| item.get("playlistPanelVideoRenderer"));
            let Some(video) = video else {
                continue;
            };
            let vid = video.get("videoId").and_then(Value::as_str).unwrap_or("");
            if !is_video_id(vid) {
                continue;
            }
            let title = runs_text(video.get("title"));
            if title.is_empty() {
                continue;
            }
            let Some(key) = video_id_key(vid) else {
                continue;
            };
            if !seen.insert(key) {
                continue;
            }
            let artist = extract_panel_artist(video);
            let duration_sec = parse_duration_seconds(&runs_text_cow(video.get("lengthText")));
            let art_track = art_track_of(
                video
                    .get("navigationEndpoint")
                    .and_then(|n| n.get("watchEndpoint")),
            );
            tracks.push(Track {
                video_id: vid.to_string(),
                set_video_id: None,
                title,
                artist,
                duration_sec,
                art_track,
                rank: None,
                rank_trend: None,
                plays: None,
            });
        }
    }
    tracks
}

fn parse_home_chips(page: &Value, active_params: &str) -> Vec<HomeChip> {
    let mut nodes = Vec::new();
    if let Some(cloud) = find_first(page, "chipCloudRenderer") {
        find_all(cloud, "chipCloudChipRenderer", &mut nodes);
    } else {
        find_all(page, "chipCloudChipRenderer", &mut nodes);
    }
    let mut chips = Vec::new();
    let mut seen = HashSet::new();
    for chip in nodes {
        let label = runs_text(chip.get("text"));
        if label.is_empty()
            || matches!(
                label.as_str(),
                "팟캐스트" | "Podcasts" | "Podcast"
            )
        {
            continue;
        }
        let ep = chip
            .get("navigationEndpoint")
            .and_then(|n| n.get("browseEndpoint"));
        let browse_id = ep.and_then(|e| e.get("browseId")).and_then(Value::as_str);
        if let Some(bid) = browse_id {
            if bid != "FEmusic_home" {
                continue;
            }
        }
        let selected = chip.get("isSelected").and_then(Value::as_bool) == Some(true);
        let raw_params = ep
            .and_then(|e| e.get("params"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if !is_browse_params(raw_params) {
            continue;
        }
        let params = if selected && raw_params.is_empty() {
            active_params.to_string()
        } else {
            raw_params.to_string()
        };
        if !selected && params.is_empty() {
            continue;
        }
        if seen.insert(label.clone()) {
            chips.push(HomeChip {
                label,
                params,
                selected,
            });
        }
    }
    chips
}

fn parse_search_suggestions(data: &Value) -> SearchSuggestions {
    let mut sections = Vec::new();
    find_all(data, "searchSuggestionsSectionRenderer", &mut sections);

    let mut queries = Vec::new();
    let mut seen_queries = HashSet::new();
    let mut items = Vec::new();
    let mut seen_items = HashSet::new();

    for section in sections {
        let Some(contents) = section.get("contents").and_then(Value::as_array) else {
            continue;
        };
        for entry in contents {
            let suggestion = entry
                .get("historySuggestionRenderer")
                .map(|r| (r, true))
                .or_else(|| entry.get("searchSuggestionRenderer").map(|r| (r, false)));
            if let Some((renderer, history)) = suggestion {
                let text = renderer
                    .get("navigationEndpoint")
                    .and_then(|n| n.get("searchEndpoint"))
                    .and_then(|s| s.get("query"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| runs_text(renderer.get("suggestion")));
                if !text.is_empty() && seen_queries.insert(text.to_lowercase()) {
                    queries.push(SearchSuggestionQuery { text, history });
                }
                continue;
            }
            if let Some(card) = card_of(entry) {
                if seen_items.insert(card.key()) {
                    items.push(card);
                }
            }
        }
    }

    SearchSuggestions { queries, items }
}

fn combine_search_results(
    top: AppResult<Option<MusicTopResult>>,
    videos: AppResult<Vec<Track>>,
    artists: AppResult<Vec<MusicLink>>,
    albums: AppResult<Vec<MusicLink>>,
    playlists: AppResult<Vec<MusicLink>>,
) -> AppResult<(Arc<MusicSearch>, bool)> {
    let failed_sections: Vec<String> = [
        ("topResult", top.is_err()),
        ("videos", videos.is_err()),
        ("artists", artists.is_err()),
        ("albums", albums.is_err()),
        ("playlists", playlists.is_err()),
    ]
    .into_iter()
    .filter(|(_, failed)| *failed)
    .map(|(section, _)| section.to_owned())
    .collect();
    if failed_sections.len() == 5 {
        return Err(AppError::user("검색에 실패했습니다."));
    }
    // Do not cache partial results. Retry must request missing sections again.
    let complete = failed_sections.is_empty();
    let result = MusicSearch {
        failed_sections,
        top_result: top.unwrap_or_default(),
        videos: videos.unwrap_or_default(),
        artists: artists.unwrap_or_default(),
        albums: albums.unwrap_or_default(),
        playlists: playlists.unwrap_or_default(),
    };
    Ok((Arc::new(result), complete))
}

async fn search_top_result(yt: &InnerTube, query: &str) -> AppResult<Option<MusicTopResult>> {
    let data = yt
        .execute(ClientKind::YtMusic, "/search", json!({ "query": query }))
        .await?;
    Ok(find_first(&data, "musicCardShelfRenderer").and_then(parse_top_result))
}

fn parse_top_result(shelf: &Value) -> Option<MusicTopResult> {
    let title = runs_text(shelf.get("title"));
    if title.is_empty() {
        return None;
    }
    let subtitle = subtitle_text(shelf.get("subtitle"));
    let thumb_node = shelf.get("thumbnail");
    let thumbnail = pick_thumbnail_from_node(thumb_node, COVER_THUMBNAIL_PX);

    let title_nav = shelf
        .get("title")
        .and_then(|t| t.get("runs"))
        .and_then(Value::as_array)
        .and_then(|runs| runs.iter().find_map(|r| r.get("navigationEndpoint")));
    let nav = shelf.get("onTap").or(title_nav);

    let card = if let Some(watch) = nav.and_then(|n| n.get("watchEndpoint")) {
        let vid = watch.get("videoId").and_then(Value::as_str)?;
        if !is_video_id(vid) {
            return None;
        }
        let sub_runs = shelf
            .get("subtitle")
            .and_then(|s| s.get("runs"))
            .and_then(Value::as_array);
        let artist = sub_runs
            .map(|runs| extract_artists_from_runs(runs))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| subtitle.clone());
        let duration_sec = sub_runs.and_then(|runs| {
            runs.iter().rev().find_map(|r| {
                r.get("text")
                    .and_then(Value::as_str)
                    .and_then(parse_duration_seconds)
            })
        });
        let plays = shelf
            .get("subtitle")
            .and_then(extract_plays_from_text_value);
        MusicCard::Song {
            track: Track {
                video_id: vid.to_string(),
                set_video_id: None,
                title,
                artist,
                duration_sec,
                art_track: art_track_of(Some(watch)),
                rank: None,
                rank_trend: None,
                plays,
            },
        }
    } else {
        let ep = nav.and_then(|n| n.get("browseEndpoint"))?;
        let kind = link_kind_from_browse(ep)?;
        let id = ep.get("browseId").and_then(Value::as_str);
        let link = link_of(kind, id, title, subtitle.clone(), thumb_node)?;
        MusicCard::from_link(link)
    };

    let (mut radio_id, mut radio_params) = (None, None);
    if let Some(buttons) = shelf.get("buttons").and_then(Value::as_array) {
        for btn in buttons {
            let Some(renderer) = btn.get("buttonRenderer") else {
                continue;
            };
            let (pid, params) = extract_watch_playlist_target(
                renderer
                    .get("command")
                    .or_else(|| renderer.get("navigationEndpoint")),
            );
            if let Some(pid) = pid {
                let icon = renderer
                    .get("icon")
                    .and_then(|i| i.get("iconType"))
                    .and_then(Value::as_str);
                if icon == Some("MIX") || pid.starts_with("RD") || radio_id.is_none() {
                    let is_mix = icon == Some("MIX") || pid.starts_with("RD");
                    radio_id = Some(pid);
                    radio_params = params;
                    if is_mix {
                        break;
                    }
                }
            }
        }
    }

    let card_key = card.key();
    let sub_items = shelf
        .get("contents")
        .and_then(Value::as_array)
        .map(|items| {
            cards_of(items)
                .into_iter()
                .filter(|c| c.key() != card_key)
                .take(4)
                .collect()
        })
        .unwrap_or_default();

    Some(MusicTopResult {
        card,
        subtitle,
        thumbnail,
        radio_id,
        radio_params,
        sub_items,
    })
}

async fn search_music_shelves(
    yt: &InnerTube,
    query: &str,
    params: &str,
    mut on_contents: impl FnMut(&[Value]),
) -> AppResult<()> {
    let data = yt
        .execute(
            ClientKind::YtMusic,
            "/search",
            json!({ "query": query, "params": params }),
        )
        .await?;
    let mut shelves = Vec::new();
    find_all(&data, "musicShelfRenderer", &mut shelves);
    for shelf in shelves {
        if let Some(contents) = shelf.get("contents").and_then(Value::as_array) {
            on_contents(contents);
        }
    }
    Ok(())
}

async fn search_music_videos(yt: &InnerTube, query: &str) -> AppResult<Vec<Track>> {
    let mut tracks = Vec::new();
    let mut seen = HashSet::new();
    search_music_shelves(yt, query, "EgWKAQIQAQ%3D%3D", |contents| {
        collect_tracks(&mut tracks, &mut seen, contents, "");
    })
    .await?;
    Ok(tracks)
}

async fn search_music_kind(
    yt: &InnerTube,
    query: &str,
    kind: MusicLinkKind,
    params: &str,
) -> AppResult<Vec<MusicLink>> {
    let mut links = Vec::new();
    let mut seen = HashSet::new();
    search_music_shelves(yt, query, params, |contents| {
        collect_links(&mut links, &mut seen, contents, kind);
    })
    .await?;
    Ok(links)
}

async fn for_each_listed_page<F>(
    yt: &InnerTube,
    session: &SessionContext,
    container: &Value,
    is_grid: bool,
    mut on_items: F,
) -> AppResult<()>
where
    F: FnMut(&[Value]),
{
    let field = if is_grid { "items" } else { "contents" };
    let initial = container
        .get(field)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    on_items(initial);
    let mut continuation =
        renderer_continuation(container).or_else(|| continuation_token_from_items(initial));

    for _ in 1..LIST_PAGES {
        let Some(token) = continuation else {
            break;
        };
        let page = yt
            .execute_for(
                session,
                ClientKind::YtMusic,
                "/browse",
                json!({ "continuation": token }),
            )
            .await?;
        let (more_items, next_token) = extract_continuation_items(&page);
        if more_items.is_empty() {
            break;
        }
        on_items(more_items);
        continuation = next_token;
    }
    Ok(())
}

fn pick_thumbnail_from_node(node: Option<&Value>, target: u64) -> Option<String> {
    let v = node?;
    let arr = v
        .get("musicThumbnailRenderer")
        .and_then(|r| r.get("thumbnail"))
        .and_then(|t| t.get("thumbnails"))
        .or_else(|| {
            v.get("croppedSquareThumbnailRenderer")
                .and_then(|r| r.get("thumbnail"))
                .and_then(|t| t.get("thumbnails"))
        })
        .or_else(|| v.get("thumbnails"))
        .and_then(Value::as_array)?;

    let mut picked: Option<(&str, u64)> = None;
    for t in arr {
        let Some(url) = t.get("url").and_then(Value::as_str) else {
            continue;
        };
        if !url.starts_with("https://") {
            continue;
        }
        let width = t.get("width").and_then(Value::as_u64).unwrap_or(0);
        match picked {
            None => picked = Some((url, width)),
            Some((_, pw)) => {
                let better = if width >= target {
                    pw < target || width < pw
                } else {
                    pw < width
                };
                if better {
                    picked = Some((url, width));
                }
            }
        }
    }
    picked.map(|(u, _)| u.to_string())
}

fn art_track_of(watch_endpoint: Option<&Value>) -> Option<bool> {
    let vtype = watch_endpoint?
        .get("watchEndpointMusicSupportedConfigs")?
        .get("watchEndpointMusicConfig")?
        .get("musicVideoType")?
        .as_str()?;
    Some(vtype == "MUSIC_VIDEO_TYPE_ATV")
}

fn flex_column_text(item: &Value, index: usize) -> Option<&Value> {
    item.get("flexColumns")?
        .as_array()?
        .get(index)?
        .get("musicResponsiveListItemFlexColumnRenderer")?
        .get("text")
}

fn is_type_badge(text: &str) -> bool {
    matches!(
        text,
        "노래"
            | "동영상"
            | "Song"
            | "Video"
            | "앨범"
            | "Album"
            | "싱글"
            | "Single"
            | "EP"
            | "재생목록"
            | "Playlist"
            | "아티스트"
            | "Artist"
    )
}

fn is_separator_run(text: &str) -> bool {
    matches!(text, " • " | "•" | ", " | "," | " & " | "&" | " 및 " | "및" | " and ")
}

fn is_views_or_plays(text: &str) -> bool {
    text.contains("조회수")
        || text.contains("재생")
        || text.contains("views")
        || text.contains("plays")
        || text.contains("회")
}

pub(crate) fn is_play_count_text(raw: &str) -> bool {
    let text = raw.trim();
    if text.is_empty() || text.chars().count() > 40 {
        return false;
    }
    if !text.bytes().any(|b| b.is_ascii_digit()) {
        return false;
    }
    if text.contains("조회수")
        || text.contains("재생")
        || text.contains("回視聴")
        || text.contains("回再生")
    {
        return true;
    }
    if text.ends_with("회") && text.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    lower.contains(" play") || lower.contains(" view")
}

fn extract_plays_from_run_iter<'a>(
    runs: impl Iterator<Item = (&'a str, bool)> + Clone,
) -> Option<String> {
    let mut all_unlinked = true;
    let mut any_text = false;
    for (text, has_nav) in runs.clone() {
        if has_nav {
            all_unlinked = false;
            continue;
        }
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            any_text = true;
            if is_play_count_text(trimmed) {
                return Some(trimmed.to_string());
            }
        }
    }
    if all_unlinked && any_text {
        let mut combined = String::new();
        for (text, _) in runs {
            combined.push_str(text);
        }
        let trimmed = combined.trim();
        if is_play_count_text(trimmed) {
            return Some(trimmed.to_string());
        }
    }
    None
}

fn extract_plays_from_text_value(text_node: &Value) -> Option<String> {
    if let Some(simple) = text_node.get("simpleText").and_then(Value::as_str) {
        let trimmed = simple.trim();
        if is_play_count_text(trimmed) {
            return Some(trimmed.to_string());
        }
    }
    let runs = text_node.get("runs").and_then(Value::as_array)?;
    extract_plays_from_run_iter(runs.iter().map(|r| {
        let text = r.get("text").and_then(Value::as_str).unwrap_or("");
        let has_nav = r.get("navigationEndpoint").is_some();
        (text, has_nav)
    }))
}

fn extract_plays_from_raw_text(text: &RawText<'_>) -> Option<String> {
    if let Some(ref simple) = text.simple_text {
        let trimmed = simple.trim();
        if is_play_count_text(trimmed) {
            return Some(trimmed.to_string());
        }
    }
    extract_plays_from_run_iter(
        text.runs
            .iter()
            .map(|r| (r.text.as_ref(), r.navigation_endpoint.is_some())),
    )
}

fn extract_artists_from_iter<'a>(runs: impl Iterator<Item = (&'a str, bool)> + Clone) -> String {
    // First prefer runs explicitly linked to artist pages
    let mut out = String::new();
    for (text, is_artist) in runs.clone() {
        if is_artist {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                if !out.is_empty() {
                    out.push_str(", ");
                }
                out.push_str(trimmed);
            }
        }
    }
    if !out.is_empty() {
        return out;
    }

    // Fallback: gather artist segment(s) from subtitle runs before album/duration/views
    let mut seg = String::new();
    for (text, _) in runs {
        if text.trim() == "•" {
            if !seg.is_empty() {
                if !is_type_badge(&seg)
                    && parse_duration_seconds(&seg).is_none()
                    && !is_views_or_plays(&seg)
                {
                    return seg;
                }
                seg.clear();
            }
        } else if !is_separator_run(text) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                if !seg.is_empty() {
                    seg.push_str(", ");
                }
                seg.push_str(trimmed);
            }
        }
    }
    if !seg.is_empty()
        && !is_type_badge(&seg)
        && parse_duration_seconds(&seg).is_none()
        && !is_views_or_plays(&seg)
    {
        return seg;
    }
    String::new()
}

fn extract_artists_from_runs(runs: &[Value]) -> String {
    extract_artists_from_iter(runs.iter().map(|run| {
        let is_artist = run
            .get("navigationEndpoint")
            .and_then(|n| n.get("browseEndpoint"))
            .and_then(browse_page_type)
            == Some("MUSIC_PAGE_TYPE_ARTIST");
        (run.get("text").and_then(Value::as_str).unwrap_or(""), is_artist)
    }))
}

fn join_panel_byline<'a>(texts: impl Iterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for raw in texts {
        let text = raw.trim();
        if text == "•" {
            break;
        }
        if !text.is_empty() && !matches!(text, "," | "&" | "및" | "and") {
            if !out.is_empty() {
                out.push_str(", ");
            }
            out.push_str(text);
        }
    }
    out
}

fn extract_panel_artist(video: &Value) -> String {
    if let Some(runs) = video
        .get("longBylineText")
        .and_then(|v| v.get("runs"))
        .and_then(Value::as_array)
    {
        let out = join_panel_byline(
            runs.iter()
                .map(|r| r.get("text").and_then(Value::as_str).unwrap_or("")),
        );
        if !out.is_empty() {
            return out;
        }
    }
    let short = runs_text(video.get("shortBylineText"));
    if short == "N/A" { String::new() } else { short }
}

fn track_of_row(item: &Value, fallback_artist: &str) -> Option<Track> {
    let title_col = flex_column_text(item, 0);
    let title = runs_text(title_col);
    if title.is_empty() {
        return None;
    }

    let overlay_watch = item
        .get("overlay")
        .and_then(|o| o.get("musicItemThumbnailOverlayRenderer"))
        .and_then(|r| r.get("content"))
        .and_then(|c| c.get("musicPlayButtonRenderer"))
        .and_then(|b| b.get("playNavigationEndpoint"))
        .and_then(|e| e.get("watchEndpoint"));

    let title_watch = title_col
        .and_then(|t| t.get("runs"))
        .and_then(Value::as_array)
        .and_then(|runs| {
            runs.iter().find_map(|r| {
                r.get("navigationEndpoint")
                    .and_then(|n| n.get("watchEndpoint"))
            })
        });

    let video_id = item
        .get("playlistItemData")
        .and_then(|p| p.get("videoId"))
        .and_then(Value::as_str)
        .or_else(|| overlay_watch.and_then(|w| w.get("videoId")).and_then(Value::as_str))
        .or_else(|| title_watch.and_then(|w| w.get("videoId")).and_then(Value::as_str))?;

    if !is_video_id(video_id) {
        return None;
    }

    let col1_runs = flex_column_text(item, 1)
        .and_then(|t| t.get("runs"))
        .and_then(Value::as_array);
    let mut artist = col1_runs
        .map(|runs| extract_artists_from_runs(runs))
        .unwrap_or_default();
    if artist.is_empty() {
        artist = fallback_artist.to_string();
    }

    let mut duration_sec = item
        .get("fixedColumns")
        .and_then(Value::as_array)
        .and_then(|cols| {
            cols.iter().find_map(|c| {
                let text = runs_text_cow(
                    c.get("musicResponsiveListItemFixedColumnRenderer")
                        .and_then(|r| r.get("text")),
                );
                parse_duration_seconds(&text)
            })
        });
    if duration_sec.is_none() {
        if let Some(runs) = col1_runs {
            duration_sec = runs.iter().rev().find_map(|r| {
                r.get("text")
                    .and_then(Value::as_str)
                    .and_then(parse_duration_seconds)
            });
        }
    }

    let art_track = art_track_of(overlay_watch).or_else(|| art_track_of(title_watch));
    let (rank, rank_trend) = parse_rank_column(item);
    let plays = item
        .get("flexColumns")
        .and_then(Value::as_array)
        .and_then(|cols| {
            cols.iter().skip(1).find_map(|c| {
                c.get("musicResponsiveListItemFlexColumnRenderer")
                    .and_then(|r| r.get("text"))
                    .and_then(extract_plays_from_text_value)
            })
        });

    Some(Track {
        video_id: video_id.to_string(),
        set_video_id: item.pointer("/playlistItemData/playlistSetVideoId")
            .and_then(Value::as_str)
            .filter(|id| is_continuation_token(id))
            .map(str::to_owned)
            .or_else(|| {
                let menu = RawRowMenu::deserialize(item.get("menu")?).ok()?;
                menu.entry_id(video_id).map(str::to_owned)
            }),
        title,
        artist,
        duration_sec,
        art_track,
        rank,
        rank_trend,
        plays,
    })
}

// Saved charts can arrive in the account's library order. A VL browse alias,
// an OLAK album ID, a "Top" title or a custom index alone isn't a chart signal.
fn sort_chart_tracks(collection: &mut MusicCollection) {
    if collection.kind != CollectionKind::Playlist
        || collection.editable
        || collection.playlist_progress.is_some()
        || collection.tracks.len() < 2
    {
        return;
    }
    if !normalize_playlist_id(&collection.id).starts_with("PL4fGSI1pDJn") {
        let official_category = collection.artist.trim().eq_ignore_ascii_case("YouTube Music")
            && collection.artist_runs.iter().all(|run| run.id.is_none())
            && collection.subtitle.split(['·', '•']).any(|field| {
                let field = field.trim();
                field == "차트" || field.eq_ignore_ascii_case("chart") || field.eq_ignore_ascii_case("charts")
            });
        if !official_category {
            return;
        }
    }
    let tracks = &mut collection.tracks;
    if tracks.is_sorted_by_key(|track| track.rank) {
        return;
    }
    let mut seen = HashSet::with_capacity(tracks.len());
    if tracks.iter().all(|track| track.rank.is_some_and(|rank| rank > 0 && seen.insert(rank))) {
        tracks.sort_by_key(|track| track.rank);
    }
}

fn positive_rank(text: &str) -> Option<u32> {
    let text = text.trim();
    if !text.as_bytes().first()?.is_ascii_digit() {
        return None;
    }
    text.parse().ok().filter(|n| *n > 0)
}

fn parse_rank_trend(icon: &str) -> Option<RankTrend> {
    match icon {
        "ARROW_DROP_UP" => Some(RankTrend::Up),
        "ARROW_DROP_DOWN" => Some(RankTrend::Down),
        "ARROW_CHART_NEUTRAL" => Some(RankTrend::Same),
        _ => None,
    }
}

fn parse_rank_column(item: &Value) -> (Option<u32>, Option<RankTrend>) {
    let Some(col) = item
        .get("customIndexColumn")
        .and_then(|c| c.get("musicCustomIndexColumnRenderer"))
    else {
        return (None, None);
    };
    let rank = positive_rank(&runs_text_cow(col.get("text")));
    let trend = col
        .get("icon")
        .and_then(|i| i.get("iconType"))
        .and_then(Value::as_str)
        .and_then(parse_rank_trend);
    (rank, trend)
}

pub(crate) fn collect_tracks(
    into: &mut Vec<Track>,
    seen: &mut HashSet<[u8; 11]>,
    nodes: &[Value],
    fallback_artist: &str,
) {
    into.reserve(nodes.len());
    seen.reserve(nodes.len());
    for node in nodes {
        let Some(item) = node.get("musicResponsiveListItemRenderer") else {
            continue;
        };
        let Some(track) = track_of_row(item, fallback_artist) else {
            continue;
        };
        if let Some(key) = video_id_key(&track.video_id) {
            if seen.insert(key) {
                into.push(track);
            }
        }
    }
}

fn clean_link_id(kind: MusicLinkKind, id: &str) -> &str {
    match kind {
        MusicLinkKind::Playlist => normalize_playlist_id(id),
        MusicLinkKind::Artist => id
            .strip_prefix("MPLA")
            .filter(|rest| rest.starts_with("UC"))
            .unwrap_or(id),
        MusicLinkKind::Album => id,
    }
}

fn link_of(
    kind: MusicLinkKind,
    id: Option<&str>,
    title: String,
    subtitle: String,
    thumb_node: Option<&Value>,
) -> Option<MusicLink> {
    let raw_id = id?;
    let clean = clean_link_id(kind, raw_id);
    if !is_music_id(clean) || title.is_empty() {
        return None;
    }
    Some(MusicLink {
        kind,
        id: clean.to_string(),
        title,
        subtitle,
        thumbnail: pick_thumbnail_from_node(thumb_node, CARD_THUMBNAIL_PX),
    })
}

fn link_kind_from_browse(endpoint: &Value) -> Option<MusicLinkKind> {
    match browse_page_type(endpoint) {
        Some("MUSIC_PAGE_TYPE_ALBUM") => return Some(MusicLinkKind::Album),
        Some("MUSIC_PAGE_TYPE_PLAYLIST") => return Some(MusicLinkKind::Playlist),
        Some("MUSIC_PAGE_TYPE_ARTIST")
        | Some("MUSIC_PAGE_TYPE_LIBRARY_ARTIST")
        | Some("MUSIC_PAGE_TYPE_USER_CHANNEL") => return Some(MusicLinkKind::Artist),
        _ => {}
    }
    let id = endpoint.get("browseId").and_then(Value::as_str)?;
    if id.starts_with("MPREb_") || id.starts_with("FEmusic_library_privately_owned_release") {
        Some(MusicLinkKind::Album)
    } else if id.starts_with("VL") || id.starts_with("PL") || id == "LM" {
        Some(MusicLinkKind::Playlist)
    } else if id.starts_with("UC")
        || id.starts_with("MPLAUC")
        || id.starts_with("FEmusic_library_privately_owned_artist")
    {
        Some(MusicLinkKind::Artist)
    } else {
        None
    }
}

fn is_browsable_id(id: &str) -> bool {
    id.starts_with("MPAD")
        || id.strip_prefix("FEmusic_").is_some_and(|rest| {
            rest.starts_with("new_releases")
                || rest.starts_with("charts")
                || rest.starts_with("moods_and_genres")
                || rest.starts_with("listen_again")
                || rest.starts_with("quick_picks")
                || rest.starts_with("explore")
        })
}

fn screen_of(browse_endpoint: Option<&Value>) -> Option<(String, String)> {
    let ep = browse_endpoint?;
    let id = ep.get("browseId")?.as_str()?;
    let params = ep.get("params").and_then(Value::as_str).unwrap_or("");
    if !is_browsable_id(id) || !is_music_id(id) || !is_browse_params(params) {
        return None;
    }
    Some((id.to_string(), params.to_string()))
}

fn more_of(browse_endpoint: Option<&Value>) -> Option<ShelfMore> {
    let ep = browse_endpoint?;
    let id = ep.get("browseId").and_then(Value::as_str)?;
    if id.starts_with("VL") {
        let playlist_id = normalize_playlist_id(id);
        if playlist_id != id && is_music_id(playlist_id) {
            return Some(ShelfMore::Playlist {
                id: playlist_id.to_string(),
            });
        }
        return None;
    }
    let (bid, params) = screen_of(Some(ep))?;
    Some(ShelfMore::Browse { id: bid, params })
}

fn card_of(node: &Value) -> Option<MusicCard> {
    if let Some(item) = node.get("musicResponsiveListItemRenderer") {
        if let Some(ep) = item
            .get("navigationEndpoint")
            .and_then(|n| n.get("browseEndpoint"))
        {
            if let Some(kind) = link_kind_from_browse(ep) {
                let id = ep.get("browseId").and_then(Value::as_str);
                let title = runs_text(flex_column_text(item, 0));
                let subtitle = subtitle_text(flex_column_text(item, 1));
                return link_of(kind, id, title, subtitle, item.get("thumbnail"))
                    .map(MusicCard::from_link);
            }
        }
        if let Some(track) = track_of_row(item, "") {
            return Some(MusicCard::Song { track });
        }
        return None;
    }

    if let Some(item) = node.get("musicTwoRowItemRenderer") {
        let title = runs_text(item.get("title"));
        let subtitle = subtitle_text(item.get("subtitle"));
        let nav = item.get("navigationEndpoint");

        if let Some(watch) = nav.and_then(|n| n.get("watchEndpoint")) {
            let vid = watch.get("videoId").and_then(Value::as_str)?;
            if !is_video_id(vid) || title.is_empty() {
                return None;
            }
            let artist = item
                .get("subtitle")
                .and_then(|s| s.get("runs"))
                .and_then(Value::as_array)
                .map(|runs| extract_artists_from_runs(runs))
                .filter(|s| !s.is_empty())
                .unwrap_or(subtitle);
            let plays = item
                .get("subtitle")
                .and_then(extract_plays_from_text_value);
            return Some(MusicCard::Song {
                track: Track {
                    video_id: vid.to_string(),
                    set_video_id: None,
                    title,
                    artist,
                    duration_sec: None,
                    art_track: art_track_of(Some(watch)),
                    rank: None,
                    rank_trend: None,
                    plays,
                },
            });
        }

        if let Some(ep) = nav.and_then(|n| n.get("browseEndpoint")) {
            if let Some(kind) = link_kind_from_browse(ep) {
                let id = ep.get("browseId").and_then(Value::as_str);
                return link_of(kind, id, title, subtitle, item.get("thumbnailRenderer"))
                    .map(MusicCard::from_link);
            }
        }
        return None;
    }

    if let Some(btn) = node.get("musicNavigationButtonRenderer") {
        let ep = btn
            .get("clickCommand")
            .and_then(|c| c.get("browseEndpoint"));
        let (id, params) = screen_of(ep)?;
        let title = runs_text(btn.get("buttonText"));
        if title.is_empty() {
            return None;
        }
        return Some(MusicCard::Browse { id, params, title });
    }

    None
}

fn collect_cards(into: &mut Vec<MusicCard>, seen: &mut HashSet<String>, nodes: &[Value]) {
    for node in nodes {
        let Some(card) = card_of(node) else {
            continue;
        };
        if seen.insert(card.key()) {
            into.push(card);
        }
    }
}

fn cards_of(nodes: &[Value]) -> Vec<MusicCard> {
    let mut cards = Vec::with_capacity(nodes.len());
    let mut seen = HashSet::with_capacity(nodes.len());
    collect_cards(&mut cards, &mut seen, nodes);
    cards
}

fn collect_links(
    into: &mut Vec<MusicLink>,
    seen: &mut HashSet<String>,
    nodes: &[Value],
    kind: MusicLinkKind,
) {
    for node in nodes {
        let Some(card) = card_of(node) else {
            continue;
        };
        if seen.insert(card.key()) {
            if let Some(link) = card.into_link() {
                if link.kind == kind {
                    into.push(link);
                }
            }
        }
    }
}

fn shelves_of(sections: &[Value]) -> Vec<MusicShelf> {
    let mut shelves = Vec::new();
    for section in sections {
        let Some(carousel) = section.get("musicCarouselShelfRenderer") else {
            continue;
        };
        let header = carousel
            .get("header")
            .and_then(|h| h.get("musicCarouselShelfBasicHeaderRenderer"));
        let title = runs_text(header.and_then(|h| h.get("title")));
        let contents = carousel
            .get("contents")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let cards = cards_of(contents);
        if !title.is_empty() && !cards.is_empty() {
            let more_ep = header
                .and_then(|h| h.get("moreContentButton"))
                .and_then(|b| b.get("buttonRenderer"))
                .and_then(|r| r.get("navigationEndpoint"))
                .and_then(|n| n.get("browseEndpoint"));
            shelves.push(MusicShelf {
                title,
                cards,
                more: more_of(more_ep),
                grid: false,
            });
        }
    }
    shelves
}

fn owns_playlist(node: &Value) -> bool {
    let Some(items) = node
        .get("musicTwoRowItemRenderer")
        .and_then(|r| r.get("menu"))
        .and_then(|m| m.get("menuRenderer"))
        .and_then(|r| r.get("items"))
        .and_then(Value::as_array)
    else {
        return false;
    };
    items.iter().any(|entry| {
        let icon = entry
            .get("menuNavigationItemRenderer")
            .or_else(|| entry.get("menuServiceItemRenderer"))
            .and_then(|r| r.get("icon"))
            .and_then(|i| i.get("iconType"))
            .and_then(Value::as_str);
        icon == Some("DELETE")
    })
}

struct ParsedHeader {
    title: String,
    subtitle: String,
    description: String,
    artist: String,
    artist_runs: Vec<ArtistRun>,
    thumbnail: Option<String>,
}

#[cfg(test)]
fn find_collection_header(data: &Value) -> Option<&Value> {
    let mut detail_fallback = None;
    find_preferred_or_fallback(
        data,
        "musicResponsiveHeaderRenderer",
        "musicDetailHeaderRenderer",
        &mut detail_fallback,
    )
    .or(detail_fallback)
}

fn parse_artist_runs(runs: Option<&Vec<Value>>) -> Vec<ArtistRun> {
    let Some(runs) = runs else {
        return Vec::new();
    };
    runs.iter()
        .filter_map(|run| {
            let text = run.get("text")?.as_str()?.to_string();
            let ep = run
                .get("navigationEndpoint")
                .and_then(|n| n.get("browseEndpoint"));
            let id = ep.and_then(|e| e.get("browseId")).and_then(Value::as_str);
            let page_type = ep.and_then(browse_page_type);
            let artist_id = match (id, page_type) {
                (
                    Some(bid),
                    Some(
                        "MUSIC_PAGE_TYPE_ARTIST"
                        | "MUSIC_PAGE_TYPE_LIBRARY_ARTIST"
                        | "MUSIC_PAGE_TYPE_USER_CHANNEL",
                    )
                    | None,
                ) => normalize_artist_browse_id(bid).map(str::to_string),
                _ => None,
            };
            Some(ArtistRun {
                text,
                id: artist_id,
            })
        })
        .collect()
}

fn parse_collection_header(header: Option<&Value>) -> ParsedHeader {
    let Some(h) = header else {
        return ParsedHeader {
            title: String::new(),
            subtitle: String::new(),
            description: String::new(),
            artist: String::new(),
            artist_runs: Vec::new(),
            thumbnail: None,
        };
    };
    let title = runs_text(h.get("title"));
    let subtitle = subtitle_text(h.get("subtitle"));
    let description = runs_text(
        h.get("description")
            .and_then(|d| d.get("musicDescriptionShelfRenderer"))
            .and_then(|r| r.get("description"))
            .or_else(|| h.get("description")),
    );
    let strapline = h.get("straplineTextOne");
    let artist = runs_text(strapline);
    let artist_runs =
        parse_artist_runs(strapline.and_then(|s| s.get("runs")).and_then(Value::as_array));
    ParsedHeader {
        title,
        subtitle,
        description,
        artist,
        artist_runs,
        thumbnail: pick_thumbnail_from_node(h.get("thumbnail"), COVER_THUMBNAIL_PX),
    }
}

fn extract_watch_playlist_target(nav: Option<&Value>) -> (Option<String>, Option<String>) {
    let Some(ep) = nav.and_then(|n| {
        n.get("watchPlaylistEndpoint")
            .or_else(|| n.get("watchEndpoint"))
    }) else {
        return (None, None);
    };
    let pid = ep
        .get("playlistId")
        .and_then(Value::as_str)
        .filter(|s| is_music_id(s))
        .map(str::to_string);
    let params = ep
        .get("params")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && is_browse_params(s))
        .map(str::to_string);
    (pid, params)
}

fn parse_artist_header_button(
    header: Option<&Value>,
    button_key: &str,
) -> (Option<String>, Option<String>) {
    let Some(btn) = header.and_then(|h| h.get(button_key)) else {
        return (None, None);
    };
    let nav = btn
        .get("buttonRenderer")
        .and_then(|r| r.get("navigationEndpoint").or_else(|| r.get("command")))
        .or_else(|| {
            btn.get("buttonViewModel")
                .and_then(|v| v.get("onTap"))
                .and_then(|t| t.get("innertubeCommand"))
        });
    extract_watch_playlist_target(nav)
}

fn parse_collection_radio(header: Option<&Value>) -> (Option<String>, Option<String>) {
    let Some(h) = header else {
        return (None, None);
    };
    let Some(item) = find_first_matching(h, "menuNavigationItemRenderer", &|item| {
        if item
            .get("icon")
            .and_then(|i| i.get("iconType"))
            .and_then(Value::as_str)
            != Some("MIX")
        {
            return false;
        }
        extract_watch_playlist_target(item.get("navigationEndpoint"))
            .0
            .is_some()
    }) else {
        return (None, None);
    };
    extract_watch_playlist_target(item.get("navigationEndpoint"))
}

fn parse_save_of(header: Option<&Value>) -> (Option<String>, Option<bool>) {
    let Some(buttons) = header
        .and_then(|h| h.get("buttons"))
        .and_then(Value::as_array)
    else {
        return (None, None);
    };
    for btn in buttons {
        let Some(toggle) = btn.get("toggleButtonRenderer") else {
            continue;
        };
        let save_id = toggle
            .get("defaultServiceEndpoint")
            .and_then(|e| e.get("likeEndpoint"))
            .and_then(|l| l.get("target"))
            .and_then(|t| t.get("playlistId"))
            .and_then(Value::as_str)
            .or_else(|| {
                toggle
                    .get("toggledServiceEndpoint")
                    .and_then(|e| e.get("likeEndpoint"))
                    .and_then(|l| l.get("target"))
                    .and_then(|t| t.get("playlistId"))
                    .and_then(Value::as_str)
            });
        if let Some(id) = save_id.filter(|s| is_music_id(s)) {
            let saved = toggle
                .get("isToggled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            return (Some(id.to_string()), Some(saved));
        }
    }
    (None, None)
}

fn section_list_parts(list: &Value) -> (&[Value], Option<String>) {
    let contents = list
        .get("contents")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let cont = renderer_continuation(list).or_else(|| continuation_token_from_items(contents));
    (contents, cont)
}

fn extract_section_list_contents(data: &Value) -> &[Value] {
    extract_first_section_list(data).0
}

fn extract_first_section_list(data: &Value) -> (&[Value], Option<String>) {
    find_first(data, "sectionListRenderer")
        .map(section_list_parts)
        .unwrap_or((&[], None))
}

fn extract_section_list_continuation_page(data: &Value) -> (&[Value], Option<String>) {
    if let Some(cont) = data
        .get("continuationContents")
        .and_then(|c| c.get("sectionListContinuation"))
    {
        return section_list_parts(cont);
    }
    extract_continuation_items(data)
}

fn extract_section_list_continuation(data: &Value) -> Option<String> {
    if let Some(cont) = data
        .get("continuationContents")
        .and_then(|c| c.get("sectionListContinuation"))
        .and_then(renderer_continuation)
    {
        return Some(cont);
    }
    let mut lists = Vec::new();
    find_all(data, "sectionListRenderer", &mut lists);
    lists.into_iter().find_map(|list| section_list_parts(list).1)
}

fn extract_continuation_items(page: &Value) -> (&[Value], Option<String>) {
    if let Some(cc) = page.get("continuationContents") {
        for (renderer_key, list_key) in [
            ("musicPlaylistShelfContinuation", "contents"),
            ("musicShelfContinuation", "contents"),
            ("gridContinuation", "items"),
            ("sectionListContinuation", "contents"),
        ] {
            if let Some(cont) = cc.get(renderer_key) {
                let items = cont
                    .get(list_key)
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let next =
                    renderer_continuation(cont).or_else(|| continuation_token_from_items(items));
                return (items, next);
            }
        }
    }
    if let Some(actions) = page
        .get("onResponseReceivedActions")
        .and_then(Value::as_array)
    {
        for action in actions {
            if let Some(items) = action
                .get("appendContinuationItemsAction")
                .and_then(|a| a.get("continuationItems"))
                .and_then(Value::as_array)
            {
                let next = continuation_token_from_items(items);
                return (items.as_slice(), next);
            }
        }
    }
    (&[], None)
}

fn feedback_token_of(endpoint: Option<&Value>) -> Option<String> {
    let token = endpoint?.get("feedbackToken")?.as_str()?;
    if is_feedback_token(token) {
        Some(token.to_string())
    } else {
        None
    }
}

fn toggle_of(menu: &[Value], icons: &[(&str, bool)]) -> Option<MenuToggle> {
    for entry in menu {
        let Some(item) = entry.get("toggleMenuServiceItemRenderer") else {
            continue;
        };
        let Some(icon) = item
            .get("defaultIcon")
            .and_then(|i| i.get("iconType"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let Some(&(_, default_on)) = icons.iter().find(|&&(k, _)| k == icon) else {
            continue;
        };
        let Some(normal) = feedback_token_of(
            item.get("defaultServiceEndpoint")
                .and_then(|e| e.get("feedbackEndpoint")),
        ) else {
            continue;
        };
        let Some(flipped) = feedback_token_of(
            item.get("toggledServiceEndpoint")
                .and_then(|e| e.get("feedbackEndpoint")),
        ) else {
            continue;
        };
        let toggled = item.get("isToggled").and_then(Value::as_bool) == Some(true);
        let (token, undo_token) = if toggled {
            (flipped, normal)
        } else {
            (normal, flipped)
        };
        return Some(MenuToggle {
            on: default_on != toggled,
            token,
            undo_token,
        });
    }
    None
}

pub(crate) fn is_album_browse_id(id: &str) -> bool {
    is_music_id(id)
        && (id.starts_with("MPR") || id.starts_with("FEmusic_library_privately_owned_release"))
}

pub(crate) fn normalize_artist_browse_id(id: &str) -> Option<&str> {
    let clean = id
        .strip_prefix("MPLA")
        .filter(|rest| rest.starts_with("UC"))
        .unwrap_or(id);
    if is_music_id(clean)
        && (clean.starts_with("UC") || clean.starts_with("FEmusic_library_privately_owned_artist"))
    {
        Some(clean)
    } else {
        None
    }
}

fn wrapper_panel_renderers(wrapper: &Value) -> Vec<&Value> {
    let mut out = Vec::new();
    if let Some(primary) = wrapper
        .get("primaryRenderer")
        .and_then(|p| p.get("playlistPanelVideoRenderer"))
    {
        out.push(primary);
    }
    if let Some(counterparts) = wrapper.get("counterpart").and_then(Value::as_array) {
        for cp in counterparts {
            if let Some(r) = cp
                .get("counterpartRenderer")
                .and_then(|c| c.get("playlistPanelVideoRenderer"))
            {
                out.push(r);
            }
        }
    }
    out
}

/// Resolves candidate `playlistPanelVideoRenderer` nodes for `video_id` from a `/next` payload.
///
/// Ordering guarantees `candidates[0]` is the exact-matching renderer when present (preserving
/// per-video library/pin toggles), followed by sibling renderers inside the same
/// `playlistPanelVideoWrapperRenderer` (so an OMV counterpart can inherit its ATV's official
/// album/artist target). Falls back to the first panel item when YouTube remaps `video_id`.
pub(crate) fn resolve_panel_videos<'a>(data: &'a Value, video_id: &str) -> Vec<&'a Value> {
    let panel_contents = find_first(data, "playlistPanelRenderer")
        .and_then(|panel| panel.get("contents"))
        .and_then(Value::as_array);
    let mut first_fallback: Option<Vec<&'a Value>> = None;

    if let Some(contents) = panel_contents {
        for item in contents {
            if let Some(wrapper) = item.get("playlistPanelVideoWrapperRenderer") {
                let mut renderers = wrapper_panel_renderers(wrapper);
                if let Some(pos) = renderers
                    .iter()
                    .position(|r| r.get("videoId").and_then(Value::as_str) == Some(video_id))
                {
                    if pos > 0 {
                        let matched = renderers.remove(pos);
                        renderers.insert(0, matched);
                    }
                    return renderers;
                }
                if first_fallback.is_none() && !renderers.is_empty() {
                    first_fallback = Some(renderers);
                }
            } else if let Some(video) = item.get("playlistPanelVideoRenderer") {
                if video.get("videoId").and_then(Value::as_str) == Some(video_id) {
                    return vec![video];
                }
                if first_fallback.is_none() {
                    first_fallback = Some(vec![video]);
                }
            }
        }
    }

    if let Some(video) = find_first_matching(data, "playlistPanelVideoRenderer", &|c| {
        c.get("videoId").and_then(Value::as_str) == Some(video_id)
    }) {
        return vec![video];
    }

    first_fallback.unwrap_or_else(|| {
        find_first(data, "playlistPanelVideoRenderer")
            .into_iter()
            .collect()
    })
}

fn renderer_menu_items(video: &Value) -> &[Value] {
    video
        .get("menu")
        .and_then(|m| m.get("menuRenderer"))
        .and_then(|r| r.get("items"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn renderer_byline_runs(video: &Value) -> impl Iterator<Item = &Value> {
    let long = video
        .get("longBylineText")
        .and_then(|b| b.get("runs"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    let short = video
        .get("shortBylineText")
        .and_then(|b| b.get("runs"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    long.chain(short)
}

fn menu_browse_items(menu: &[Value]) -> impl Iterator<Item = (Option<&str>, &str, Option<&str>)> {
    menu.iter().filter_map(|entry| {
        let item = entry.get("menuNavigationItemRenderer")?;
        let ep = item.get("navigationEndpoint")?.get("browseEndpoint")?;
        let bid = ep.get("browseId")?.as_str()?;
        let icon = item
            .get("icon")
            .and_then(|i| i.get("iconType"))
            .and_then(Value::as_str);
        Some((icon, bid, browse_page_type(ep)))
    })
}

fn album_browse_from_menu(menu: &[Value]) -> Option<String> {
    menu_browse_items(menu).find_map(|(icon, bid, page_type)| {
        ((icon == Some("ALBUM") || page_type == Some("MUSIC_PAGE_TYPE_ALBUM"))
            && is_album_browse_id(bid))
        .then(|| bid.to_string())
    })
}

fn artist_browse_from_menu(menu: &[Value]) -> Option<String> {
    menu_browse_items(menu).find_map(|(icon, bid, page_type)| {
        let is_artist_item = icon == Some("ARTIST")
            || matches!(
                page_type,
                Some(
                    "MUSIC_PAGE_TYPE_ARTIST"
                        | "MUSIC_PAGE_TYPE_LIBRARY_ARTIST"
                        | "MUSIC_PAGE_TYPE_USER_CHANNEL"
                )
            );
        if is_artist_item {
            normalize_artist_browse_id(bid).map(str::to_string)
        } else {
            None
        }
    })
}

pub(crate) fn extract_album_id_from_renderer(video: &Value) -> Option<String> {
    if let Some(id) = album_browse_from_menu(renderer_menu_items(video)) {
        return Some(id);
    }
    for run in renderer_byline_runs(video) {
        let Some(ep) = run
            .get("navigationEndpoint")
            .and_then(|n| n.get("browseEndpoint"))
        else {
            continue;
        };
        let Some(bid) = ep.get("browseId").and_then(Value::as_str) else {
            continue;
        };
        if (browse_page_type(ep) == Some("MUSIC_PAGE_TYPE_ALBUM") || is_album_browse_id(bid))
            && is_album_browse_id(bid)
        {
            return Some(bid.to_string());
        }
    }
    None
}

fn extract_artist_id_from_renderer(video: &Value) -> Option<String> {
    if let Some(id) = artist_browse_from_menu(renderer_menu_items(video)) {
        return Some(id);
    }
    let mut channel_fallback: Option<String> = None;
    for run in renderer_byline_runs(video) {
        let Some(ep) = run
            .get("navigationEndpoint")
            .and_then(|n| n.get("browseEndpoint"))
        else {
            continue;
        };
        let Some(bid) = ep.get("browseId").and_then(Value::as_str) else {
            continue;
        };
        let Some(clean) = normalize_artist_browse_id(bid) else {
            continue;
        };
        match browse_page_type(ep) {
            Some("MUSIC_PAGE_TYPE_ARTIST" | "MUSIC_PAGE_TYPE_LIBRARY_ARTIST") => {
                return Some(clean.to_string());
            }
            Some("MUSIC_PAGE_TYPE_USER_CHANNEL") | None if channel_fallback.is_none() => {
                channel_fallback = Some(clean.to_string());
            }
            _ => {}
        }
    }
    channel_fallback
}

fn parse_track_menu(data: &Value, video_id: &str, logged_in: bool) -> TrackMenuInfo {
    let candidates = resolve_panel_videos(data, video_id);
    let primary_menu = candidates
        .first()
        .map(|v| renderer_menu_items(v))
        .unwrap_or(&[]);

    let album_id = candidates
        .iter()
        .find_map(|v| extract_album_id_from_renderer(v));
    let artist_id = candidates
        .iter()
        .find_map(|v| extract_artist_id_from_renderer(v));

    if !logged_in {
        return TrackMenuInfo {
            album_id,
            artist_id,
            disliked: false,
            library: None,
            pin: None,
        };
    }

    TrackMenuInfo {
        album_id,
        artist_id,
        disliked: like_status_of(data).as_deref() == Some("DISLIKE"),
        library: toggle_of(
            primary_menu,
            &[
                ("BOOKMARK_BORDER", false),
                ("BOOKMARK", true),
                ("LIBRARY_ADD", false),
                ("LIBRARY_SAVED", true),
            ],
        ),
        pin: toggle_of(primary_menu, &[("KEEP", false), ("KEEP_OFF", true)]),
    }
}

fn like_status_of(data: &Value) -> Option<String> {
    let actions = data
        .get("playerOverlays")?
        .get("playerOverlayRenderer")?
        .get("actions")?
        .as_array()?;
    for action in actions {
        if let Some(status) = action
            .get("likeButtonRenderer")
            .and_then(|r| r.get("likeStatus"))
            .and_then(Value::as_str)
        {
            return Some(status.to_string());
        }
    }
    None
}

fn find_remove_from_history_token(item: &Value) -> Option<String> {
    let menu = item
        .get("menu")?
        .get("menuRenderer")?
        .get("items")?
        .as_array()?;
    for entry in menu {
        let Some(svc) = entry.get("menuServiceItemRenderer") else {
            continue;
        };
        if svc
            .get("icon")
            .and_then(|i| i.get("iconType"))
            .and_then(Value::as_str)
            == Some("REMOVE_FROM_HISTORY")
        {
            return feedback_token_of(
                svc.get("serviceEndpoint")
                    .and_then(|e| e.get("feedbackEndpoint")),
            );
        }
    }
    None
}

#[cfg(test)]
pub(crate) mod prop_bridge {
    use super::*;

    pub(crate) fn clean_link_id(kind: MusicLinkKind, id: &str) -> &str {
        super::clean_link_id(kind, id)
    }
    pub(crate) fn is_browsable_id(id: &str) -> bool {
        super::is_browsable_id(id)
    }
    pub(crate) fn parse_artist_runs(runs: Option<&Vec<Value>>) -> Vec<ArtistRun> {
        super::parse_artist_runs(runs)
    }
    pub(crate) fn toggle_of(menu: &[Value], icons: &[(&str, bool)]) -> Option<MenuToggle> {
        super::toggle_of(menu, icons)
    }
    pub(crate) fn parse_home_chips(page: &Value, active_params: &str) -> Vec<HomeChip> {
        super::parse_home_chips(page, active_params)
    }
    pub(crate) fn album_browse_from_menu(menu: &[Value]) -> Option<String> {
        super::album_browse_from_menu(menu)
    }
    pub(crate) fn artist_browse_from_menu(menu: &[Value]) -> Option<String> {
        super::artist_browse_from_menu(menu)
    }
    pub(crate) fn extract_artist_id_from_renderer(video: &Value) -> Option<String> {
        super::extract_artist_id_from_renderer(video)
    }
    pub(crate) fn parse_track_menu(data: &Value, video_id: &str, logged_in: bool) -> TrackMenuInfo {
        super::parse_track_menu(data, video_id, logged_in)
    }
    pub(crate) fn parse_panel_tracks(panel: &Value, exclude_video_id: Option<&str>) -> Vec<Track> {
        super::parse_panel_tracks(panel, exclude_video_id)
    }
    pub(crate) fn parse_panel_tracks_bytes(
        bytes: &[u8],
        exclude_video_id: Option<&str>,
    ) -> serde_json::Result<Option<Vec<Track>>> {
        super::parse_panel_tracks_bytes(bytes, exclude_video_id)
    }
    pub(crate) fn parse_collection_browse_album_tracks(
        bytes: &[u8],
        fallback_artist: &str,
    ) -> serde_json::Result<Vec<Track>> {
        let parsed = super::parse_collection_browse_bytes(bytes, false)?;
        Ok(parsed.into_tracks(fallback_artist))
    }
    pub(crate) fn parse_collection_browse_playlist_parts(
        bytes: &[u8],
    ) -> serde_json::Result<(Vec<Track>, Option<String>, bool)> {
        let parsed = super::parse_collection_browse_bytes(bytes, true)?;
        let editable = parsed.editable;
        let (tracks, cont) = parsed.into_playlist_parts();
        Ok((tracks, cont, editable))
    }
    pub(crate) fn parse_playlist_continuation_bytes(
        bytes: &[u8],
        tracks: &mut Vec<Track>,
    ) -> serde_json::Result<(bool, Option<String>)> {
        super::parse_playlist_continuation_bytes(bytes, tracks)
    }
    pub(crate) fn service_cache_insert(
        svc: &MusicService,
        key: String,
        val: Arc<dyn std::any::Any + Send + Sync>,
    ) {
        svc.cache.insert_direct(key, val);
    }
    pub(crate) fn service_cache_contains(svc: &MusicService, key: &str) -> bool {
        svc.cache.contains_key(key)
    }
}

#[cfg(test)]
pub(crate) fn live_read_only_service() -> MusicService {
    let data_dir = std::path::PathBuf::from(std::env::var_os("APPDATA").expect("APPDATA")).join("MeloDesk");
    let account = crate::account::AccountManager::read_only(data_dir).expect("connected MeloDesk account");
    let http = reqwest::Client::builder().timeout(Duration::from_secs(30)).build().unwrap();
    MusicService::new(Arc::new(InnerTube::new(http, account)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_of_continues_past_matching_icon_missing_tokens() {
        let menu = vec![
            // Matching icon missing defaultServiceEndpoint token
            json!({
                "toggleMenuServiceItemRenderer": {
                    "defaultIcon": { "iconType": "BOOKMARK_BORDER" },
                    "defaultServiceEndpoint": {},
                    "toggledServiceEndpoint": { "feedbackEndpoint": { "feedbackToken": "tok_only_flipped" } }
                }
            }),
            // Matching icon with valid default token but missing toggledServiceEndpoint token
            json!({
                "toggleMenuServiceItemRenderer": {
                    "defaultIcon": { "iconType": "BOOKMARK" },
                    "defaultServiceEndpoint": { "feedbackEndpoint": { "feedbackToken": "tok_only_normal" } },
                    "toggledServiceEndpoint": {}
                }
            }),
            // Valid later matching entry must still be returned
            json!({
                "toggleMenuServiceItemRenderer": {
                    "defaultIcon": { "iconType": "LIBRARY_ADD" },
                    "defaultServiceEndpoint": { "feedbackEndpoint": { "feedbackToken": "tok_add" } },
                    "toggledServiceEndpoint": { "feedbackEndpoint": { "feedbackToken": "tok_rm" } },
                    "isToggled": true
                }
            }),
        ];
        let parsed = toggle_of(
            &menu,
            &[
                ("BOOKMARK_BORDER", false),
                ("BOOKMARK", true),
                ("LIBRARY_ADD", false),
            ],
        )
        .expect("should fall through to third matching entry");
        assert!(parsed.on);
        assert_eq!(parsed.token, "tok_rm");
        assert_eq!(parsed.undo_token, "tok_add");

        // When all matching entries lack required tokens, returns None.
        assert!(toggle_of(&menu[..2], &[("BOOKMARK_BORDER", false), ("BOOKMARK", true)]).is_none());
    }

    #[test]
    fn search_distinguishes_empty_partial_and_failed_results() {
        let (empty, cache) = combine_search_results(
            Ok(None), Ok(vec![]), Ok(vec![]), Ok(vec![]), Ok(vec![]),
        ).unwrap();
        assert!(cache);
        assert!(empty.failed_sections.is_empty());
        let failure = || AppError::user("offline");
        let (partial, cache) = combine_search_results(
            Ok(None), Ok(vec![]), Err(failure()), Ok(vec![]), Err(failure()),
        ).unwrap();
        assert!(!cache);
        assert_eq!(serde_json::to_value(&partial).unwrap()["failedSections"], json!(["artists", "playlists"]));
        assert!(combine_search_results(
            Err(failure()), Err(failure()), Err(failure()), Err(failure()), Err(failure()),
        ).is_err());
    }

    #[test]
    fn parse_search_suggestions_extracts_history_queries_and_items() {
        let data = json!({
            "contents": [
                {
                    "searchSuggestionsSectionRenderer": {
                        "contents": [
                            {
                                "historySuggestionRenderer": {
                                    "suggestion": { "runs": [{ "text": "아이유" }] },
                                    "navigationEndpoint": { "searchEndpoint": { "query": "아이유" } }
                                }
                            },
                            {
                                "searchSuggestionRenderer": {
                                    "suggestion": { "runs": [{ "text": "아이유 밤편지" }] },
                                    "navigationEndpoint": { "searchEndpoint": { "query": "아이유 밤편지" } }
                                }
                            }
                        ]
                    }
                },
                {
                    "searchSuggestionsSectionRenderer": {
                        "contents": [
                            {
                                "musicResponsiveListItemRenderer": {
                                    "playlistItemData": { "videoId": "D1PvIWdJ8xo" },
                                    "flexColumns": [
                                        {
                                            "musicResponsiveListItemFlexColumnRenderer": {
                                                "text": { "runs": [{ "text": "Blueming" }] }
                                            }
                                        },
                                        {
                                            "musicResponsiveListItemFlexColumnRenderer": {
                                                "text": { "runs": [{ "text": "노래" }, { "text": " • " }, { "text": "아이유" }, { "text": " • " }, { "text": "3:37" }] }
                                            }
                                        }
                                    ]
                                }
                            },
                            {
                                "musicResponsiveListItemRenderer": {
                                    "navigationEndpoint": {
                                        "browseEndpoint": {
                                            "browseId": "UC3SyT4_WLHzN7JmHQwKQZww",
                                            "browseEndpointContextSupportedConfigs": {
                                                "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_ARTIST" }
                                            }
                                        }
                                    },
                                    "flexColumns": [
                                        {
                                            "musicResponsiveListItemFlexColumnRenderer": {
                                                "text": { "runs": [{ "text": "아이유" }] }
                                            }
                                        },
                                        {
                                            "musicResponsiveListItemFlexColumnRenderer": {
                                                "text": { "runs": [{ "text": "아티스트" }] }
                                            }
                                        }
                                    ]
                                }
                            }
                        ]
                    }
                }
            ]
        });
        let parsed = parse_search_suggestions(&data);
        assert_eq!(parsed.queries.len(), 2);
        assert!(parsed.queries[0].history);
        assert_eq!(parsed.queries[0].text, "아이유");
        assert!(!parsed.queries[1].history);
        assert_eq!(parsed.queries[1].text, "아이유 밤편지");
        assert_eq!(parsed.items.len(), 2);
        assert!(matches!(&parsed.items[0], MusicCard::Song { track } if track.video_id == "D1PvIWdJ8xo"));
        assert!(matches!(&parsed.items[1], MusicCard::Artist { id, .. } if id == "UC3SyT4_WLHzN7JmHQwKQZww"));
    }

    #[test]
    fn parse_home_chips_filters_podcasts_and_tracks_selected_params() {
        let page = json!({
            "chips": [
                {
                    "chipCloudChipRenderer": {
                        "text": { "runs": [{ "text": "운동" }] },
                        "isSelected": true,
                        "navigationEndpoint": { "browseEndpoint": { "browseId": "FEmusic_home" } }
                    }
                },
                {
                    "chipCloudChipRenderer": {
                        "text": { "runs": [{ "text": "팟캐스트" }] },
                        "navigationEndpoint": { "browseEndpoint": { "browseId": "FEmusic_home", "params": "PODCAST_PARAM" } }
                    }
                },
                {
                    "chipCloudChipRenderer": {
                        "text": { "runs": [{ "text": "휴식" }] },
                        "navigationEndpoint": { "browseEndpoint": { "browseId": "FEmusic_home", "params": "RELAX_PARAM" } }
                    }
                }
            ]
        });
        let chips = parse_home_chips(&page, "WORKOUT_PARAM");
        assert_eq!(chips.len(), 2);
        assert_eq!(chips[0].label, "운동");
        assert!(chips[0].selected);
        assert_eq!(chips[0].params, "WORKOUT_PARAM");
        assert_eq!(chips[1].label, "휴식");
        assert!(!chips[1].selected);
        assert_eq!(chips[1].params, "RELAX_PARAM");
    }

    #[test]
    fn parse_top_result_handles_artist_card_with_radio_and_sub_items() {
        let shelf = json!({
            "title": { "runs": [{ "text": "아이유" }] },
            "subtitle": { "runs": [{ "text": "아티스트" }, { "text": " • " }, { "text": "구독자 1000만명" }] },
            "thumbnail": {
                "musicThumbnailRenderer": {
                    "thumbnail": { "thumbnails": [{ "url": "https://lh3.googleusercontent.com/img", "width": 544 }] }
                }
            },
            "onTap": {
                "browseEndpoint": {
                    "browseId": "UC3SyT4_WLHzN7JmHQwKQZww",
                    "browseEndpointContextSupportedConfigs": {
                        "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_ARTIST" }
                    }
                }
            },
            "buttons": [
                {
                    "buttonRenderer": {
                        "icon": { "iconType": "MIX" },
                        "command": {
                            "watchPlaylistEndpoint": { "playlistId": "RDEM12345", "params": "wAEB" }
                        }
                    }
                }
            ],
            "contents": [
                {
                    "musicResponsiveListItemRenderer": {
                        "playlistItemData": { "videoId": "D1PvIWdJ8xo" },
                        "flexColumns": [
                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Blueming" }] } } },
                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "아이유" }, { "text": " • " }, { "text": "3:37" }] } } }
                        ]
                    }
                }
            ]
        });
        let top = parse_top_result(&shelf).expect("top result");
        assert!(matches!(top.card, MusicCard::Artist { ref id, .. } if id == "UC3SyT4_WLHzN7JmHQwKQZww"));
        assert_eq!(top.radio_id.as_deref(), Some("RDEM12345"));
        assert_eq!(top.radio_params.as_deref(), Some("wAEB"));
        assert_eq!(top.sub_items.len(), 1);
    }

    #[test]
    fn playlist_rows_keep_duplicate_entry_ids_from_data_and_remove_menu() {
        let mut row = json!({
            "playlistItemData": { "videoId": "D1PvIWdJ8xo", "playlistSetVideoId": "first" },
            "flexColumns": [{ "musicResponsiveListItemFlexColumnRenderer": { "text": { "simpleText": "Song" } } }]
        });
        let first = row.clone();
        row["playlistItemData"] = json!({"videoId": "D1PvIWdJ8xo"});
        row["menu"] = json!({"menuRenderer": {"items": [{"menuServiceItemRenderer": {"serviceEndpoint": {
            "playlistEditEndpoint": {"actions": [{"removedVideoId": "D1PvIWdJ8xo", "setVideoId": "second"}]}
        }}}]}});
        for (item, id) in [(first, "first"), (row, "second")] {
            let value = track_of_row(&item, "").unwrap();
            let raw = RawTrackRow::deserialize(&item).unwrap().into_track("").unwrap();
            assert_eq!(raw.set_video_id.as_deref(), Some(id));
            assert_eq!(value, raw);
        }
    }

    #[test]
    fn track_of_row_parses_chart_rank_and_trend() {
        let make = |rank: &str, icon: &str| {
            json!({
                "playlistItemData": { "videoId": "D1PvIWdJ8xo" },
                "flexColumns": [
                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Song" }] } } },
                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Artist" }] } } }
                ],
                "customIndexColumn": {
                    "musicCustomIndexColumnRenderer": {
                        "text": { "runs": [{ "text": rank }] },
                        "icon": { "iconType": icon }
                    }
                }
            })
        };
        let up = track_of_row(&make("2", "ARROW_DROP_UP"), "").unwrap();
        assert_eq!(up.rank, Some(2));
        assert_eq!(up.rank_trend, Some(RankTrend::Up));

        let down = track_of_row(&make("5", "ARROW_DROP_DOWN"), "").unwrap();
        assert_eq!(down.rank, Some(5));
        assert_eq!(down.rank_trend, Some(RankTrend::Down));

        let same = track_of_row(&make("1", "ARROW_CHART_NEUTRAL"), "").unwrap();
        assert_eq!(same.rank, Some(1));
        assert_eq!(same.rank_trend, Some(RankTrend::Same));

        for invalid in ["", "0", "-1", "+2", "1.5", "4294967296"] {
            let row = make(invalid, "ARROW_DROP_UP");
            assert_eq!(track_of_row(&row, "").unwrap().rank, None);
            assert_eq!(RawTrackRow::deserialize(&row).unwrap().into_track("").unwrap().rank, None);
        }
    }

    fn ranked_collection(id: &str, ranks: [Option<u32>; 3]) -> MusicCollection {
        let tracks = ["aaaaaaaaaaa", "bbbbbbbbbbb", "ccccccccccc"].into_iter().zip(ranks)
            .map(|(video, rank)| Track {
                video_id: video.to_string(),
                title: video.to_string(),
                set_video_id: Some(format!("entry-{video}")),
                artist: String::new(),
                duration_sec: None,
                art_track: None,
                plays: None,
                rank,
                rank_trend: Some(RankTrend::Up),
            }).collect();
        MusicCollection {
            kind: CollectionKind::Playlist,
            id: id.to_string(),
            title: "Top 100".into(),
            subtitle: "Playlist".into(),
            description: String::new(),
            artist: String::new(),
            artist_runs: Vec::new(),
            thumbnail: None,
            tracks,
            playlist_progress: None,
            editable: false,
            saved: Some(true),
            privacy: None,
            radio_id: None,
            radio_params: None,
        }
    }

    #[test]
    fn official_charts_sort_whole_tracks_only_after_the_last_page() {
        let ranks = [Some(5), Some(1), Some(2)];
        for id in ["PL4fGSI1pDJn_example", "VLPL4fGSI1pDJn_example", "VLVLPL4fGSI1pDJn_example"] {
            let mut chart = ranked_collection(id, ranks);
            let original = chart.tracks.clone();
            chart.playlist_progress = Some(PlaylistProgress {
                token: "p2".into(), retry: true, visited: HashSet::new(),
                paging: Default::default(), empty_pages: 0,
            });
            sort_chart_tracks(&mut chart);
            assert_eq!(chart.tracks, original);
            chart.playlist_progress = None;
            sort_chart_tracks(&mut chart);
            assert_eq!(chart.tracks, [original[1].clone(), original[2].clone(), original[0].clone()]);
        }
        for category in ["차트 · 100곡", "Music • Charts", "Chart"] {
            let mut chart = ranked_collection("PLother", ranks);
            chart.artist = "YouTube Music".into();
            chart.subtitle = category.into();
            sort_chart_tracks(&mut chart);
            assert_eq!(chart.tracks[0].rank, Some(1));
            assert_eq!(chart.tracks[2].rank, Some(5));
        }
    }

    #[test]
    fn unranked_missing_duplicate_and_invalid_ranks_preserve_server_order() {
        for ranks in [
            [None, None, None],
            [Some(3), None, Some(1)],
            [Some(3), Some(1), Some(3)],
            [Some(3), Some(0), Some(1)],
        ] {
            let mut chart = ranked_collection("PL4fGSI1pDJn_example", ranks);
            let original = chart.tracks.clone();
            sort_chart_tracks(&mut chart);
            assert_eq!(chart.tracks, original);
        }
    }

    #[test]
    fn never_reorder_user_playlists_albums_or_ordinary_ranked_lists() {
        let ranks = [Some(2), Some(1), Some(3)];
        let unchanged = |mut collection: MusicCollection| {
            let original = collection.tracks.clone();
            sort_chart_tracks(&mut collection);
            assert_eq!(collection.tracks, original);
        };
        for id in ["PLuser", "VLPLuser", "OLAK5uy_album", "VLOLAK5uy_album", "LM"] {
            let mut ordinary = ranked_collection(id, ranks);
            ordinary.artist = "YouTube Music".into();
            unchanged(ordinary);
        }
        let mut editable = ranked_collection("VLPL4fGSI1pDJn_example", ranks);
        editable.editable = true;
        unchanged(editable);
        let mut album = ranked_collection("PL4fGSI1pDJn_example", ranks);
        album.kind = CollectionKind::Album;
        unchanged(album);
        let mut user = ranked_collection("VLPLuser", ranks);
        user.subtitle = "차트 · 100곡".into();
        user.artist = "YouTube Music".into();
        user.artist_runs.push(ArtistRun { text: user.artist.clone(), id: Some("UCuser".into()) });
        unchanged(user);
    }

    #[tokio::test]
    #[ignore = "live YouTube Music playlist metadata; requires account and MELODESK_LIVE_PLAYLIST_ID"]
    async fn live_large_playlist_pages_keep_order() {
        let id = std::env::var("MELODESK_LIVE_PLAYLIST_ID").expect("public playlist ID");
        assert!(is_music_id(&id));
        let service = live_read_only_service();
        let first = service.playlist_page(&id, PlaylistLoad::First).await.unwrap();
        let next = service.playlist_page(&id, PlaylistLoad::Next(first.tracks.len())).await.unwrap();
        assert!(next.tracks.len() > first.tracks.len() && next.tracks.starts_with(&first.tracks));
        let loaded = service.playlist_page(&id, PlaylistLoad::All).await.unwrap();
        assert!(loaded.tracks.starts_with(&next.tracks));
        eprintln!("Public playlist page sizes: {} → {} → {}", first.tracks.len(), next.tracks.len(), loaded.tracks.len());
        if let Some(progress) = &loaded.playlist_progress {
            assert!(progress.retry);
            eprintln!("Retrying continuation after {} pages", progress.visited.len() + 1);
        }
        // Replay a user's retry after a partial response, or read the completed cache.
        let all = service.fetch_playlist(&id).await.unwrap();
        assert!(all.tracks.starts_with(&loaded.tracks));
        assert!(all.playlist_progress.is_none());
        eprintln!("Completed public playlist: {} tracks", all.tracks.len());
        assert!(all.tracks.len() >= 2_000);
    }

    #[tokio::test]
    #[ignore = "live YouTube Music chart metadata; requires account"]
    async fn live_official_chart_ranks() {
        let service = live_read_only_service();
        let charts = service.fetch_browse("FEmusic_charts", "").await.unwrap();
        let id = charts.shelves.iter().flat_map(|shelf| {
            let more = match &shelf.more {
                Some(ShelfMore::Playlist { id }) => Some(id),
                _ => None,
            };
            more.into_iter().chain(shelf.cards.iter().filter_map(|card| match card {
                MusicCard::Playlist { id, .. } => Some(id),
                _ => None,
            }))
        }).find(|id| normalize_playlist_id(id).starts_with("PL4fGSI1pDJn"))
            .expect("official playlist on the charts page");
        let chart = service.fetch_playlist(id).await.unwrap();
        let ranks: Vec<_> = chart.tracks.iter().filter_map(|t| t.rank).collect();
        eprintln!("Chart: {} tracks, {} ranks", chart.tracks.len(), ranks.len());
        assert!(ranks.len() > 1 && ranks.len() == chart.tracks.len());
        assert!(ranks.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn is_browsable_id_matches_original_prefix_spec() {
        for valid in [
            "MPAD1234",
            "FEmusic_new_releases",
            "FEmusic_new_releases_albums",
            "FEmusic_charts",
            "FEmusic_moods_and_genres_category",
            "FEmusic_listen_again",
            "FEmusic_quick_picks",
            "FEmusic_explore",
        ] {
            assert!(is_browsable_id(valid), "expected browsable: {valid}");
        }
        for invalid in [
            "MPREb_123",
            "VLPL123",
            "UC12345",
            "FEmusic_home",
            "FEmusic_history",
            "xMPAD123",
        ] {
            assert!(!is_browsable_id(invalid), "expected non-browsable: {invalid}");
        }
    }

    #[test]
    fn single_pass_playlist_collector_and_thumbnail_picker_preserve_priority() {
        let data = json!({
            "header": {
                "musicDetailHeaderRenderer": {
                    "title": { "runs": [{ "text": "Fallback Detail" }] }
                }
            },
            "contents": {
                "sectionListRenderer": {
                    "contents": [
                        {
                            "musicResponsiveHeaderRenderer": {
                                "title": { "runs": [{ "text": "Primary Responsive" }] },
                                "thumbnail": {
                                    "musicThumbnailRenderer": {
                                        "thumbnail": {
                                            "thumbnails": [
                                                { "url": "http://insecure.example/img", "width": 544 },
                                                { "url": "https://cdn.example/120.jpg", "width": 120 },
                                                { "url": "https://cdn.example/544.jpg", "width": 544 },
                                                { "url": "https://cdn.example/1200.jpg", "width": 1200 }
                                            ]
                                        }
                                    }
                                }
                            }
                        },
                        {
                            "musicPlaylistShelfRenderer": {
                                "contents": []
                            }
                        }
                    ]
                }
            }
        });
        let bytes = serde_json::to_vec(&data).unwrap();
        let parsed = parse_collection_browse_bytes(&bytes, true).unwrap();
        let header = parsed.header_node();
        assert_eq!(runs_text(header.and_then(|h| h.get("title"))), "Primary Responsive");
        assert_eq!(
            runs_text(find_collection_header(&data).and_then(|h| h.get("title"))),
            "Primary Responsive"
        );
        assert!(parsed.has_playlist_shelf);
        assert_eq!(
            pick_thumbnail_from_node(header.and_then(|h| h.get("thumbnail")), COVER_THUMBNAIL_PX)
                .as_deref(),
            Some("https://cdn.example/544.jpg")
        );
    }

    #[test]
    fn music_cache_forget_shelves_retains_playlists_and_library() {
        let http = reqwest::Client::new();
        let dir = std::env::temp_dir().join(format!(
            "melodesk-music-forget-test-{}-{}",
            std::process::id(),
            crate::models::now_unix_ms()
        ));
        let account = crate::account::AccountManager::new(dir.clone());
        let yt = Arc::new(InnerTube::new(http, account));
        let service = MusicService::new(yt);
        service.cache.insert_direct("home".into(), Arc::new(MusicHome::default()));
        service.cache.insert_direct("home:chip1".into(), Arc::new(MusicHome::default()));
        service.cache.insert_direct(
            "home_more:4qmFsg_tok1".into(),
            Arc::new(MusicHome::default()),
        );
        service.cache.insert_direct(
            "search:iu".into(),
            Arc::new(MusicSearch::default()),
        );
        service.cache.insert_direct(
            "library".into(),
            Arc::new(MusicLibrary {
                playlists: Vec::new(),
                albums: Vec::new(),
                artists: Vec::new(),
            }),
        );
        assert_eq!(service.cache.entry_count(), 5);
        service.forget_shelves();
        assert_eq!(service.cache.entry_count(), 1);
        assert!(service.cache.contains_key("library"));
        assert!(!service.cache.contains_key("home_more:4qmFsg_tok1"));
        assert_eq!(service.cache.order_len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn typed_browse_continuation_and_panel_parsers_match_value_parsers() {
        // 1. Playlist page 1 + continuation parity (including rank/trend & commandExecutorCommand).
        let page1 = json!({
            "responseContext": { "serviceTrackingParams": [{ "service": "GFEEDBACK" }] },
            "contents": {
                "twoColumnBrowseResultsRenderer": {
                    "tabs": [{
                        "tabRenderer": {
                            "content": {
                                "sectionListRenderer": {
                                    "contents": [
                                        {
                                            "musicEditablePlaylistDetailHeaderRenderer": {
                                                "header": {
                                                    "musicResponsiveHeaderRenderer": {
                                                        "title": { "runs": [{ "text": "My List" }] },
                                                        "subtitle": { "runs": [{ "text": "비공개 · 2곡" }] }
                                                    }
                                                },
                                                "editHeader": {
                                                    "musicPlaylistEditHeaderRenderer": { "privacy": "UNLISTED" }
                                                }
                                            }
                                        },
                                        {
                                            "musicPlaylistShelfRenderer": {
                                                "contents": [
                                                    {
                                                        "musicResponsiveListItemRenderer": {
                                                            "trackingParams": "IGNORED_BLOB",
                                                            "playlistItemData": { "videoId": "D1PvIWdJ8xo" },
                                                            "flexColumns": [
                                                                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Blueming" }] } } },
                                                                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "아이유" }, { "text": " • " }, { "text": "3:37" }] } } }
                                                            ],
                                                            "customIndexColumn": {
                                                                "musicCustomIndexColumnRenderer": {
                                                                    "text": { "runs": [{ "text": "1" }] },
                                                                    "icon": { "iconType": "ARROW_DROP_UP" }
                                                                }
                                                            }
                                                        }
                                                    },
                                                    {
                                                        "continuationItemRenderer": {
                                                            "continuationEndpoint": {
                                                                "commandExecutorCommand": {
                                                                    "commands": [{ "continuationCommand": { "token": "TOK_PAGE_2" } }]
                                                                }
                                                            }
                                                        }
                                                    }
                                                ]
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
        let p1_bytes = serde_json::to_vec(&page1).unwrap();
        let parsed = parse_collection_browse_bytes(&p1_bytes, true).unwrap();
        assert!(parsed.editable);
        assert_eq!(parsed.privacy, Some(PlaylistPrivacy::Unlisted));
        let (mut tracks, cont) = parsed.into_playlist_parts();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].video_id, "D1PvIWdJ8xo");
        assert_eq!(tracks[0].title, "Blueming");
        assert_eq!(tracks[0].artist, "아이유");
        assert_eq!(tracks[0].duration_sec, Some(217));
        assert_eq!(tracks[0].rank, Some(1));
        assert_eq!(tracks[0].rank_trend, Some(RankTrend::Up));
        assert_eq!(cont.as_deref(), Some("TOK_PAGE_2"));

        // 2. Continuation page parity.
        let page2 = json!({
            "onResponseReceivedActions": [{
                "appendContinuationItemsAction": {
                    "continuationItems": [
                        {
                            "musicResponsiveListItemRenderer": {
                                "playlistItemData": { "videoId": "dQw4w9WgXcQ" },
                                "flexColumns": [
                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Track 2" }] } } },
                                    { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Artist 2" }] } } }
                                ],
                                "fixedColumns": [
                                    { "musicResponsiveListItemFixedColumnRenderer": { "text": { "runs": [{ "text": "4:05" }] } } }
                                ]
                            }
                        }
                    ]
                }
            }]
        });
        let p2_bytes = serde_json::to_vec(&page2).unwrap();
        let (had, next) = parse_playlist_continuation_bytes(&p2_bytes, &mut tracks).unwrap();
        assert!(had);
        assert_eq!(next, None);
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[1].video_id, "dQw4w9WgXcQ");
        assert_eq!(tracks[1].duration_sec, Some(245));
        parse_playlist_continuation_bytes(&p2_bytes, &mut tracks).unwrap();
        assert_eq!(tracks.len(), 3);
        assert_eq!(tracks[1].video_id, tracks[2].video_id);

        // 3. `/next` panel tracks parity.
        let next_payload = json!({
            "contents": {
                "playlistPanelRenderer": {
                    "contents": [
                        {
                            "playlistPanelVideoWrapperRenderer": {
                                "primaryRenderer": {
                                    "playlistPanelVideoRenderer": {
                                        "videoId": "D1PvIWdJ8xo",
                                        "title": { "runs": [{ "text": "Blueming" }] },
                                        "longBylineText": { "runs": [{ "text": "IU" }, { "text": " • " }, { "text": "Love poem" }] },
                                        "lengthText": { "simpleText": "3:37" }
                                    }
                                }
                            }
                        }
                    ]
                }
            }
        });
        let panel_bytes = serde_json::to_vec(&next_payload).unwrap();
        let typed_panel = parse_panel_tracks_bytes(&panel_bytes, None).unwrap().unwrap();
        let val_panel = parse_panel_tracks(
            find_first(&next_payload, "playlistPanelRenderer").unwrap(),
            None,
        );
        assert_eq!(typed_panel, val_panel);
    }

    #[test]
    fn complete_playlist_does_not_follow_suggestions_in_the_parent_section() {
        let mut page = json!({"contents":{"sectionListRenderer":{
            "contents":[{"musicPlaylistShelfRenderer":{"contents":[
                {"musicResponsiveListItemRenderer":{
                    "playlistItemData":{"videoId":"MDE00000001"},
                    "flexColumns":[{"musicResponsiveListItemFlexColumnRenderer":{
                        "text":{"runs":[{"text":"Playlist song"}]}
                    }}]
                }}
            ]}}],
            "continuations":[{"nextContinuationData":{"continuation":"suggestions"}}]
        }}});
        let parse = |data: &Value| {
            parse_collection_browse_bytes(&serde_json::to_vec(data).unwrap(), true)
                .unwrap().into_playlist_parts()
        };
        let (tracks, next) = parse(&page);
        assert_eq!(tracks.len(), 1);
        assert_eq!(next, None);
        page["contents"]["sectionListRenderer"]["contents"][0]["musicPlaylistShelfRenderer"]["continuations"] =
            json!([{"nextContinuationData":{"continuation":"songs"}}]);
        assert_eq!(parse(&page).1.as_deref(), Some("songs"));
    }

    #[test]
    fn playlist_resume_preserves_cursor_until_a_valid_page_and_stops_cycles() {
        let mut progress = Some(PlaylistProgress {
            token: "a".into(), retry: false, visited: HashSet::new(),
            paging: Default::default(), empty_pages: 0,
        });
        let mut tracks = vec![];
        let page = |next: &str| Ok(serde_json::to_vec(&json!({
            "continuationContents": {"musicPlaylistShelfContinuation": {
                "contents": [],
                "continuations": [{"nextContinuationData": {"continuation": next}}]
            }}
        })).unwrap());
        assert!(append_playlist_page(&mut progress, &mut tracks, page("b")));
        for failure in [Err(AppError::user("offline")), Ok(b"{}".to_vec()), page("a"), page("b")] {
            assert!(!append_playlist_page(&mut progress, &mut tracks, failure));
            assert_eq!(progress.as_ref().unwrap().token, "b");
            assert_eq!(serde_json::to_value(&progress).unwrap(), json!({"retry":true}));
        }
        assert!(append_playlist_page(&mut progress, &mut tracks, page("c")));
        assert!(!progress.as_ref().unwrap().retry);
        let end = br#"{"continuationContents":{"musicPlaylistShelfContinuation":{"contents":[]}}}"#;
        assert!(!append_playlist_page(&mut progress, &mut tracks, Ok(end.to_vec())));
        assert!(progress.is_none());
    }

    #[test]
    fn playlist_and_artist_id_normalization_is_idempotent_and_canonical_in_cache() {
        // BE-09: clean_link_id(Playlist, ...) is idempotent across repeated "VL" prefixes.
        assert_eq!(clean_link_id(MusicLinkKind::Playlist, "VLVLabc123"), "abc123");
        assert_eq!(clean_link_id(MusicLinkKind::Playlist, "VLabc123"), "abc123");
        assert_eq!(clean_link_id(MusicLinkKind::Playlist, "abc123"), "abc123");
        assert_eq!(normalize_playlist_id("VLPL12345"), "PL12345");
        assert_eq!(normalize_playlist_id("VL"), "VL");

        let http = reqwest::Client::new();
        let dir = std::env::temp_dir().join(format!(
            "melodesk-be09-test-{}-{}",
            std::process::id(),
            crate::models::now_unix_ms()
        ));
        let account = crate::account::AccountManager::new(dir.clone());
        let yt = Arc::new(InnerTube::new(http, account));
        let service = MusicService::new(yt);

        // Playlist stored under canonical key is patched/forgotten via either "VLPL..." or "PL...".
        service.cache.insert_direct(
            "playlist:PL12345".into(),
            Arc::new(StoredCollection {
                collection: Arc::new(MusicCollection {
                    kind: CollectionKind::Playlist,
                    id: "PL12345".into(),
                    title: "Orig".into(),
                    subtitle: String::new(),
                    description: String::new(),
                    artist: String::new(),
                    artist_runs: Vec::new(),
                    thumbnail: None,
                    tracks: Vec::new(),
                    playlist_progress: None,
                    editable: true,
                    saved: None,
                    privacy: None,
                    radio_id: None,
                    radio_params: None,
                }),
                save_id: None,
            }),
        );
        service.patch_playlist("VLPL12345", |pl| pl.title = "Renamed".into());
        service.forget_playlist("VLPL12345");
        assert!(!service.cache.contains_key("playlist:PL12345"));

        // Artist stored under "artist:UC..." is patched when called with "MPLAUC...".
        service.cache.insert_direct(
            "artist:UC1234567890".into(),
            Arc::new(MusicArtist {
                id: "UC1234567890".into(),
                name: "Artist".into(),
                thumbnail: None,
                subscribers: String::new(),
                monthly_listeners: String::new(),
                subscribed: Some(true),
                description: String::new(),
                shuffle_id: None,
                shuffle_params: None,
                radio_id: None,
                radio_params: None,
                songs: Vec::new(),
                songs_more: None,
                shelves: Vec::new(),
            }),
        );
        service.patch_artist("MPLAUC1234567890", |a| a.subscribed = Some(false));
        let mut saw_false = false;
        service.patch_artist("UC1234567890", |a| saw_false = a.subscribed == Some(false));
        assert!(saw_false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn artist_header_buttons_parse_both_watch_endpoint_and_watch_playlist_endpoint() {
        let logged_in_header = json!({
            "playButton": {
                "buttonRenderer": {
                    "navigationEndpoint": {
                        "watchEndpoint": {
                            "videoId": "7793zr5T_3o",
                            "playlistId": "RDAOCgezu_DIBCaupaH9zpLGWg",
                            "params": "wAEB8gECGAE%3D"
                        }
                    }
                }
            },
            "startRadioButton": {
                "buttonRenderer": {
                    "navigationEndpoint": {
                        "watchEndpoint": {
                            "videoId": "7793zr5T_3o",
                            "playlistId": "RDEMCgezu_DIBCaupaH9zpLGWg",
                            "params": "wAEB"
                        }
                    }
                }
            }
        });
        assert_eq!(
            parse_artist_header_button(Some(&logged_in_header), "playButton"),
            (
                Some("RDAOCgezu_DIBCaupaH9zpLGWg".to_string()),
                Some("wAEB8gECGAE%3D".to_string())
            )
        );
        assert_eq!(
            parse_artist_header_button(Some(&logged_in_header), "startRadioButton"),
            (
                Some("RDEMCgezu_DIBCaupaH9zpLGWg".to_string()),
                Some("wAEB".to_string())
            )
        );

        let watch_playlist_header = json!({
            "playButton": {
                "buttonViewModel": {
                    "onTap": {
                        "innertubeCommand": {
                            "watchPlaylistEndpoint": {
                                "playlistId": "RDAOQWAKLFUHzBCn9nEsPHDYAw",
                                "params": "wAEB8gECGAE%3D"
                            }
                        }
                    }
                }
            },
            "startRadioButton": {
                "buttonRenderer": {
                    "navigationEndpoint": {
                        "watchPlaylistEndpoint": {
                            "playlistId": "RDEMQWAKLFUHzBCn9nEsPHDYAw",
                            "params": "wAEB"
                        }
                    }
                }
            }
        });
        assert_eq!(
            parse_artist_header_button(Some(&watch_playlist_header), "playButton"),
            (
                Some("RDAOQWAKLFUHzBCn9nEsPHDYAw".to_string()),
                Some("wAEB8gECGAE%3D".to_string())
            )
        );
        assert_eq!(
            parse_artist_header_button(Some(&watch_playlist_header), "startRadioButton"),
            (
                Some("RDEMQWAKLFUHzBCn9nEsPHDYAw".to_string()),
                Some("wAEB".to_string())
            )
        );
    }

    #[test]
    fn track_plays_extraction_matches_between_value_and_typed_parsers_without_false_positives() {
        assert!(is_play_count_text("재생 12만회"));
        assert!(is_play_count_text("조회수 5.6억회"));
        assert!(is_play_count_text("8.4만회"));
        assert!(is_play_count_text("12M plays"));
        assert!(is_play_count_text("84K views"));
        assert!(!is_play_count_text("Maroon 5"));
        assert!(!is_play_count_text("3:05"));
        assert!(!is_play_count_text("2025년"));
        assert!(!is_play_count_text("제1회 음악제"));
        assert!(!is_play_count_text("재생"));

        let artist_top_song = json!({
            "playlistItemData": { "videoId": "7793zr5T_3o" },
            "flexColumns": [
                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "ack!" }] } } },
                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "LanPage" }] } } },
                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "ten pages", "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_eSYIFAXwF5D" } } }] } } },
                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "재생 8.4만회" }] } } }
            ],
            "fixedColumns": [
                { "musicResponsiveListItemFixedColumnRenderer": { "text": { "runs": [{ "text": "2:43" }] } } }
            ]
        });
        let val_track = track_of_row(&artist_top_song, "").unwrap();
        let bytes = serde_json::to_vec(&artist_top_song).unwrap();
        let typed_row: RawTrackRow<'_> = serde_json::from_slice(&bytes).unwrap();
        let typed_track = typed_row.into_track("").unwrap();
        assert_eq!(val_track.plays.as_deref(), Some("재생 8.4만회"));
        assert_eq!(val_track, typed_track);

        let search_song = json!({
            "playlistItemData": { "videoId": "ZRtdQ81jPUQ" },
            "flexColumns": [
                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "아이돌" }] } } },
                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [
                    { "text": "YOASOBI", "navigationEndpoint": { "browseEndpoint": { "browseId": "UCI6B8NkZKqlFWoiC_xE-hzA", "browseEndpointContextSupportedConfigs": { "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_ARTIST" } } } } },
                    { "text": " • " },
                    { "text": "조회수 5.6억회" },
                    { "text": " • " },
                    { "text": "3:33" }
                ] } } }
            ]
        });
        let search_track = track_of_row(&search_song, "").unwrap();
        assert_eq!(search_track.artist, "YOASOBI");
        assert_eq!(search_track.plays.as_deref(), Some("조회수 5.6억회"));
        assert_eq!(search_track.duration_sec, Some(213));

        // Linked album/artist with digits & '회' must NOT be treated as play count
        let linked_decoy = json!({
            "playlistItemData": { "videoId": "abc123def45" },
            "flexColumns": [
                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Song" }] } } },
                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Maroon 5" }] } } },
                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "1회 기념 앨범", "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_123456" } } }] } } }
            ]
        });
        assert_eq!(track_of_row(&linked_decoy, "").unwrap().plays, None);
    }

    #[test]
    fn music_home_continuation_serialization_matches_ipc_contract() {
        let page1 = MusicHome {
            shelves: Vec::new(),
            chips: Vec::new(),
            continuation: Some("4qmFsg_page2%3D%3D".to_string()),
        };
        let v1 = serde_json::to_value(&page1).unwrap();
        assert_eq!(v1["continuation"], "4qmFsg_page2%3D%3D");

        let final_page = MusicHome {
            shelves: Vec::new(),
            chips: Vec::new(),
            continuation: None,
        };
        let v2 = serde_json::to_value(&final_page).unwrap();
        assert!(v2.get("continuation").is_none());
    }

    #[tokio::test]
    async fn fetch_home_more_rejects_invalid_token_and_unauthenticated_session() {
        let http = reqwest::Client::new();
        let dir = std::env::temp_dir().join(format!(
            "melodesk-home-more-test-{}-{}",
            std::process::id(),
            crate::models::now_unix_ms()
        ));
        let account = crate::account::AccountManager::new(dir.clone());
        let yt = Arc::new(InnerTube::new(http, account));
        let service = MusicService::new(yt);

        let bad_err = service.fetch_home_more("").await.unwrap_err();
        assert_eq!(bad_err.user_message(), BAD_REQUEST);

        let bad_ws_err = service.fetch_home_more("bad token\n").await.unwrap_err();
        assert_eq!(bad_ws_err.user_message(), BAD_REQUEST);

        let auth_err = service
            .fetch_home_more("4qmFsg_valid_token%3D%3D")
            .await
            .unwrap_err();
        assert_eq!(auth_err.user_message(), crate::error::NEED_ACCOUNT);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn music_service_cached_entry_coalesces_concurrent_loads() {
        let http = reqwest::Client::new();
        let dir = std::env::temp_dir().join(format!(
            "melodesk-music-sf-test-{}-{}",
            std::process::id(),
            crate::models::now_unix_ms()
        ));
        let account = crate::account::AccountManager::new(dir.clone());
        let yt = Arc::new(InnerTube::new(http, account));
        let service = Arc::new(MusicService::new(yt));
        let calls = Arc::new(AtomicU64::new(0));

        let mut handles = Vec::new();
        for _ in 0..8 {
            let svc = Arc::clone(&service);
            let cnt = Arc::clone(&calls);
            handles.push(tokio::spawn(async move {
                svc.cache
                    .get_or_load_typed(1, "home", || async {
                        cnt.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(25)).await;
                        Ok((Arc::new(MusicHome::default()), true))
                    })
                    .await
                    .unwrap()
            }));
        }

        let mut arcs = Vec::new();
        for h in handles {
            arcs.push(h.await.unwrap());
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        for a in &arcs[1..] {
            assert!(Arc::ptr_eq(&arcs[0], a), "all callers must share the same Arc");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_track_menu_handles_wrapper_counterpart_mplauc_iconless_and_byline_fallback() {
        // 1. ATV/OMV wrapper where user plays the OMV counterpart (lacking ALBUM) while primary ATV has both.
        let wrapper_payload = json!({
            "contents": {
                "singleColumnMusicWatchNextResultsRenderer": {
                    "tabbedRenderer": {
                        "watchNextTabbedResultsRenderer": {
                            "tabs": [{
                                "tabRenderer": {
                                    "content": {
                                        "musicQueueRenderer": {
                                            "content": {
                                                "playlistPanelRenderer": {
                                                    "contents": [{
                                                        "playlistPanelVideoWrapperRenderer": {
                                                            "primaryRenderer": {
                                                                "playlistPanelVideoRenderer": {
                                                                    "videoId": "atvVideo001",
                                                                    "menu": {
                                                                        "menuRenderer": {
                                                                            "items": [
                                                                                {
                                                                                    "menuNavigationItemRenderer": {
                                                                                        "icon": { "iconType": "MUSIC_ALBUM_ALT" },
                                                                                        "navigationEndpoint": {
                                                                                            "browseEndpoint": {
                                                                                                "browseId": "MPREb_officialAlbum",
                                                                                                "browseEndpointContextSupportedConfigs": {
                                                                                                    "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_ALBUM" }
                                                                                                }
                                                                                            }
                                                                                        }
                                                                                    }
                                                                                },
                                                                                {
                                                                                    "menuNavigationItemRenderer": {
                                                                                        "icon": { "iconType": "ARTIST" },
                                                                                        "navigationEndpoint": {
                                                                                            "browseEndpoint": {
                                                                                                "browseId": "MPLAUCartistChannel123",
                                                                                                "browseEndpointContextSupportedConfigs": {
                                                                                                    "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_LIBRARY_ARTIST" }
                                                                                                }
                                                                                            }
                                                                                        }
                                                                                    }
                                                                                }
                                                                            ]
                                                                        }
                                                                    }
                                                                }
                                                            },
                                                            "counterpart": [{
                                                                "counterpartRenderer": {
                                                                    "playlistPanelVideoRenderer": {
                                                                        "videoId": "omvVideo002",
                                                                        "menu": {
                                                                            "menuRenderer": {
                                                                                "items": [
                                                                                    {
                                                                                        "toggleMenuServiceItemRenderer": {
                                                                                            "defaultIcon": { "iconType": "KEEP" },
                                                                                            "defaultServiceEndpoint": { "feedbackEndpoint": { "feedbackToken": "pin_on" } },
                                                                                            "toggledServiceEndpoint": { "feedbackEndpoint": { "feedbackToken": "pin_off" } }
                                                                                        }
                                                                                    }
                                                                                ]
                                                                            }
                                                                        }
                                                                    }
                                                                }
                                                            }]
                                                        }
                                                    }]
                                                }
                                            }
                                        }
                                    }
                                }
                            }]
                        }
                    }
                }
            }
        });
        let info = parse_track_menu(&wrapper_payload, "omvVideo002", true);
        assert_eq!(info.album_id.as_deref(), Some("MPREb_officialAlbum"));
        assert_eq!(info.artist_id.as_deref(), Some("UCartistChannel123"));
        assert!(info.pin.is_some(), "pin toggle must still come from the matched OMV renderer");

        // 2. Non-OAC / user-channel upload: empty menu, artist only in longBylineText, plus logged-out mode strips account fields.
        let user_channel_payload = json!({
            "playerOverlays": {
                "playerOverlayRenderer": {
                    "actions": [{ "likeButtonRenderer": { "likeStatus": "DISLIKE" } }]
                }
            },
            "contents": {
                "playlistPanelRenderer": {
                    "contents": [{
                        "playlistPanelVideoRenderer": {
                            "videoId": "remapped001",
                            "longBylineText": {
                                "runs": [
                                    {
                                        "text": "Indie Channel",
                                        "navigationEndpoint": {
                                            "browseEndpoint": {
                                                "browseId": "UC5nc_ZtjKW1htCVZVRxlQAQ",
                                                "browseEndpointContextSupportedConfigs": {
                                                    "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_USER_CHANNEL" }
                                                }
                                            }
                                        }
                                    },
                                    { "text": " • " },
                                    {
                                        "text": "Indie EP",
                                        "navigationEndpoint": {
                                            "browseEndpoint": {
                                                "browseId": "MPREb_indieEp",
                                                "browseEndpointContextSupportedConfigs": {
                                                    "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_ALBUM" }
                                                }
                                            }
                                        }
                                    }
                                ]
                            },
                            "menu": { "menuRenderer": { "items": [] } }
                        }
                    }]
                }
            }
        });
        // Even with a remapped videoId mismatch, fallback panel item resolves album + channel artist.
        let anon_info = parse_track_menu(&user_channel_payload, "requested99", false);
        assert_eq!(anon_info.album_id.as_deref(), Some("MPREb_indieEp"));
        assert_eq!(anon_info.artist_id.as_deref(), Some("UC5nc_ZtjKW1htCVZVRxlQAQ"));
        assert!(!anon_info.disliked, "logged-out menu must not claim disliked state");
        assert!(anon_info.library.is_none());
        assert!(anon_info.pin.is_none());

        // 3. Podcast browseId (MPSP...) must never be misclassified as album or artist.
        let podcast_payload = json!({
            "contents": {
                "playlistPanelRenderer": {
                    "contents": [{
                        "playlistPanelVideoRenderer": {
                            "videoId": "podcast0001",
                            "menu": {
                                "menuRenderer": {
                                    "items": [{
                                        "menuNavigationItemRenderer": {
                                            "icon": { "iconType": "ALBUM" },
                                            "navigationEndpoint": {
                                                "browseEndpoint": {
                                                    "browseId": "MPSPPL12345",
                                                    "browseEndpointContextSupportedConfigs": {
                                                        "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_PODCAST_SHOW_DETAIL_PAGE" }
                                                    }
                                                }
                                            }
                                        }
                                    }]
                                }
                            }
                        }
                    }]
                }
            }
        });
        let pod_info = parse_track_menu(&podcast_payload, "podcast0001", true);
        assert_eq!(pod_info.album_id, None);
        assert_eq!(pod_info.artist_id, None);
    }

    #[test]
    fn parse_artist_runs_normalizes_library_artist_and_user_channel() {
        let runs = vec![
            json!({
                "text": "LibArtist",
                "navigationEndpoint": {
                    "browseEndpoint": {
                        "browseId": "MPLAUC1234567890",
                        "browseEndpointContextSupportedConfigs": {
                            "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_LIBRARY_ARTIST" }
                        }
                    }
                }
            }),
            json!({ "text": ", " }),
            json!({
                "text": "ChannelArtist",
                "navigationEndpoint": {
                    "browseEndpoint": {
                        "browseId": "UC0987654321",
                        "browseEndpointContextSupportedConfigs": {
                            "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_USER_CHANNEL" }
                        }
                    }
                }
            }),
        ];
        let parsed = parse_artist_runs(Some(&runs));
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].id.as_deref(), Some("UC1234567890"));
        assert_eq!(parsed[1].id, None);
        assert_eq!(parsed[2].id.as_deref(), Some("UC0987654321"));
    }
}
