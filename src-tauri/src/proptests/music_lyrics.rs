//! Property-based tests for Music, InnerTube, Lyrics, Cache, SQLite DB, Search, and IPC.
//!
//! Coverage:
//! - Historical bugs: B02, B03, B04, B05, B06, B07 (backend), B08 (backend), B17, B41, B43, B44, B45, B46, B47
//! - Formal invariants: BE-01, BE-02, BE-03, BE-04, BE-05, BE-06, BE-07, BE-09, BE-11, BE-14
//! - Wave 2A perf parity: A2 (typed L1), A5 (zero-copy serde vs Value), A6 (history summary), B1 (`match_key` fast-path)

use super::harness::{forall, forall_async, forall_shrink, no_shrink, prop_check, prop_eq, Rng};
use crate::account::{AccountManager, AtomicFlagGuard};
use crate::cache::{prop_bridge as cache_pb, LookupCache, SessionCache};
use crate::db::Database;
use crate::innertube::{self, InnerTube};
use crate::ipc::prop_bridge as ipc_pb;
use crate::library::prop_bridge as lib_pb;
use crate::lrclib::prop_bridge as lrclib_pb;
use crate::lyrics::{
    self, prop_bridge as lyrics_pb, ShiftError, MAX_LYRIC_MS, MAX_SAFE_LYRIC_MS, MAX_SHIFT_MS,
};
use crate::lyrics_providers::{self, prop_bridge as lp_pb};
use crate::lyrics_store::{self, ShiftLyricsResult};
use crate::models::{
    self, prop_bridge as models_pb, CollectionKind, LyricLine, LyricsSource, MoveTarget,
    MusicArtist, MusicCollection, MusicLinkKind, Track,
};
use crate::music::{self, prop_bridge as music_pb, MusicService, StoredCollection};
use crate::music_lyrics;
use crate::search::prop_bridge as search_pb;
use crate::track_info::prop_bridge as track_info_pb;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinSet;
use unicode_normalization::UnicodeNormalization;

// ============================================================================
// Helpers for building randomized InnerTube JSON payloads
// ============================================================================

fn mk_browse_endpoint(browse_id: &str, page_type: Option<&str>) -> Value {
    let mut ep = json!({ "browseId": browse_id });
    if let Some(pt) = page_type {
        ep["browseEndpointContextSupportedConfigs"] = json!({
            "browseEndpointContextMusicConfig": { "pageType": pt }
        });
    }
    json!({ "browseEndpoint": ep })
}

fn mk_menu_nav_item(icon: Option<&str>, browse_id: &str, page_type: Option<&str>) -> Value {
    let mut inner = json!({
        "navigationEndpoint": mk_browse_endpoint(browse_id, page_type)
    });
    if let Some(ic) = icon {
        inner["icon"] = json!({ "iconType": ic });
    }
    json!({ "menuNavigationItemRenderer": inner })
}

fn mk_toggle_item(icon: &str, def_tok: Option<&str>, tog_tok: Option<&str>) -> Value {
    let mut inner = json!({
        "defaultIcon": { "iconType": icon },
    });
    if let Some(t) = def_tok {
        inner["defaultServiceEndpoint"] = json!({ "feedbackEndpoint": { "feedbackToken": t } });
    }
    if let Some(t) = tog_tok {
        inner["toggledServiceEndpoint"] = json!({ "feedbackEndpoint": { "feedbackToken": t } });
    }
    json!({ "toggleMenuServiceItemRenderer": inner })
}

fn mk_panel_renderer(
    video_id: &str,
    menu_items: Vec<Value>,
    byline_runs: Vec<Value>,
) -> Value {
    json!({
        "videoId": video_id,
        "title": { "runs": [{ "text": format!("Song {video_id}") }] },
        "longBylineText": { "runs": byline_runs },
        "lengthText": { "runs": [{ "text": "3:21" }] },
        "menu": { "menuRenderer": { "items": menu_items } }
    })
}

fn reference_match_key(text: &str) -> String {
    let re = Regex::new(r"[\s\p{P}\p{S}]+").unwrap();
    let nfkc: String = text.nfkc().collect();
    let lower = nfkc.to_lowercase();
    let stripped = re.replace_all(&lower, "");
    if stripped.is_empty() {
        text.trim().to_string()
    } else {
        stripped.into_owned()
    }
}

/// Independent Gregorian inverse parser to verify `format_unix_ms_iso` (B46, BE-07).
fn parse_rfc3339_utc_to_unix_ms(iso: &str) -> Result<u64, String> {
    let b = iso.as_bytes();
    if b.len() != 24
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || b[19] != b'.'
        || b[23] != b'Z'
    {
        return Err(format!("invalid RFC3339 shape: '{iso}'"));
    }
    let y: i64 = iso[0..4].parse().map_err(|_| "bad year")?;
    let m: i64 = iso[5..7].parse().map_err(|_| "bad month")?;
    let d: i64 = iso[8..10].parse().map_err(|_| "bad day")?;
    let hh: u64 = iso[11..13].parse().map_err(|_| "bad hour")?;
    let mm: u64 = iso[14..16].parse().map_err(|_| "bad min")?;
    let ss: u64 = iso[17..19].parse().map_err(|_| "bad sec")?;
    let ms: u64 = iso[20..23].parse().map_err(|_| "bad ms")?;
    if !(1..=12).contains(&m) || hh >= 24 || mm >= 60 || ss >= 60 || ms >= 1000 {
        return Err(format!("out-of-range fields in '{iso}'"));
    }
    let is_leap = (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0);
    let max_d = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => if is_leap { 29 } else { 28 },
        _ => unreachable!(),
    };
    if !(1..=max_d).contains(&d) {
        return Err(format!("invalid day {d} for {y}-{m:02}"));
    }
    // Howard Hinnant's days_from_civil (independent inverse of civil_from_days).
    let y_adj = y - i64::from(m <= 2);
    let era = y_adj.div_euclid(400);
    let yoe = (y_adj - era * 400) as u64;
    let mp = if m > 2 { (m - 3) as u64 } else { (m + 9) as u64 };
    let doy = (153 * mp + 2) / 5 + (d as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + (doe as i64) - 719_468;
    if days < 0 {
        return Err(format!("negative epoch days for '{iso}'"));
    }
    Ok((days as u64) * 86_400_000 + hh * 3_600_000 + mm * 60_000 + ss * 1000 + ms)
}

// ============================================================================
// B02, B03, B04, B05, B06, B07 (backend), B08 (backend), BE-09
// ============================================================================

/// B02: `playlistPanelVideoWrapperRenderer` counterpart priority & remapped `videoId` fallback.
#[test]
fn prop_b02_wrapper_counterpart_and_remapped_video_id_resolution() {
    forall(
        "b02_wrapper_counterpart_resolution",
        400,
        |rng| {
            let primary_id = rng.video_id();
            let mut counterparts = Vec::new();
            let n_cp = rng.range_usize(1, 4);
            for _ in 0..n_cp {
                let mut id = rng.video_id();
                while id == primary_id || counterparts.contains(&id) {
                    id = rng.video_id();
                }
                counterparts.push(id);
            }
            let standalone_id = rng.video_id();
            let album_id = rng.album_browse_id();
            let artist_id = rng.uc_artist_id();
            let pick_mode = rng.range_usize(0, 4); // 0=primary, 1=counterpart, 2=standalone, 3=remapped
            let cp_idx = rng.range_usize(0, counterparts.len());
            (
                primary_id,
                counterparts,
                standalone_id,
                album_id,
                artist_id,
                pick_mode,
                cp_idx,
            )
        },
        no_shrink,
        |(primary_id, counterparts, standalone_id, album_id, artist_id, pick_mode, cp_idx)| {
            let primary = mk_panel_renderer(
                primary_id,
                vec![
                    mk_menu_nav_item(Some("ALBUM"), album_id, Some("MUSIC_PAGE_TYPE_ALBUM")),
                    mk_menu_nav_item(Some("ARTIST"), artist_id, Some("MUSIC_PAGE_TYPE_ARTIST")),
                    mk_toggle_item("KEEP", Some("prim_pin"), Some("prim_unpin")),
                ],
                vec![],
            );
            let cp_json: Vec<Value> = counterparts
                .iter()
                .enumerate()
                .map(|(i, cid)| {
                    json!({
                        "counterpartRenderer": {
                            "playlistPanelVideoRenderer": mk_panel_renderer(
                                cid,
                                vec![mk_toggle_item("KEEP", Some(&format!("cp_{i}")), Some(&format!("cp_u_{i}")))],
                                vec![],
                            )
                        }
                    })
                })
                .collect();
            let payload = json!({
                "contents": {
                    "playlistPanelRenderer": {
                        "contents": [
                            {
                                "playlistPanelVideoWrapperRenderer": {
                                    "primaryRenderer": { "playlistPanelVideoRenderer": primary },
                                    "counterpart": cp_json,
                                }
                            },
                            {
                                "playlistPanelVideoRenderer": mk_panel_renderer(standalone_id, vec![], vec![])
                            }
                        ]
                    }
                }
            });

            let target = match *pick_mode {
                0 => primary_id.as_str(),
                1 => counterparts[*cp_idx].as_str(),
                2 => standalone_id.as_str(),
                _ => "remapped999",
            };
            let candidates = music::resolve_panel_videos(&payload, target);
            prop_check!(!candidates.is_empty(), "non-empty panel must always yield candidates");

            match *pick_mode {
                0 => {
                    prop_eq!(candidates[0]["videoId"].as_str(), Some(primary_id.as_str()));
                    prop_eq!(candidates.len(), 1 + counterparts.len());
                }
                1 => {
                    let chosen = &counterparts[*cp_idx];
                    prop_eq!(candidates[0]["videoId"].as_str(), Some(chosen.as_str()));
                    prop_eq!(candidates.len(), 1 + counterparts.len());
                    let menu = music_pb::parse_track_menu(&payload, chosen, true);
                    // Counterpart inherits official album/artist from sibling primary...
                    prop_eq!(menu.album_id.as_deref(), Some(album_id.as_str()));
                    prop_eq!(menu.artist_id.as_deref(), Some(artist_id.as_str()));
                    // ...while keeping its OWN pin toggle!
                    let pin = menu.pin.ok_or("missing counterpart pin toggle")?;
                    prop_eq!(pin.token, format!("cp_{cp_idx}"));
                }
                2 => {
                    if standalone_id != primary_id && !counterparts.contains(standalone_id) {
                        prop_eq!(candidates[0]["videoId"].as_str(), Some(standalone_id.as_str()));
                    }
                }
                _ => {
                    // Remapped/absent videoId falls back to first panel wrapper renderers.
                    prop_eq!(candidates[0]["videoId"].as_str(), Some(primary_id.as_str()));
                }
            }
            Ok(())
        },
    );
}

/// B03: `MPLAUC...` library artist ID normalization & idempotence across `music` and `track_info`.
#[test]
fn prop_b03_mplauc_artist_id_normalization_and_idempotence() {
    forall_shrink(
        "b03_mplauc_artist_normalization",
        500,
        |rng| {
            let uc = rng.uc_artist_id();
            let bad_mpla = format!("MPLA{}", rng.token_str(4, 14).replace("UC", "XX"));
            let arbitrary = rng.unicode_str(24);
            (uc, bad_mpla, arbitrary)
        },
        |(uc, bad_mpla, arbitrary)| {
            let mpla_uc = format!("MPLA{uc}");
            prop_eq!(music::normalize_artist_browse_id(uc), Some(uc.as_str()));
            prop_eq!(music::normalize_artist_browse_id(&mpla_uc), Some(uc.as_str()));
            // Idempotence: f(f(x)) == f(x)
            if let Some(norm) = music::normalize_artist_browse_id(arbitrary) {
                prop_eq!(music::normalize_artist_browse_id(norm), Some(norm));
                prop_check!(models::is_music_id(norm), "normalized artist ID must be valid music_id");
            }
            if !bad_mpla.starts_with("MPLAUC") {
                prop_eq!(music::normalize_artist_browse_id(bad_mpla), None);
            }
            // Verify parse_artist_runs and track_info::artist_id_of agree on MPLAUC.
            let run = json!({
                "text": "Artist",
                "navigationEndpoint": mk_browse_endpoint(&mpla_uc, Some("MUSIC_PAGE_TYPE_LIBRARY_ARTIST"))
            });
            let runs = vec![run.clone()];
            let parsed = music_pb::parse_artist_runs(Some(&runs));
            prop_eq!(parsed.len(), 1);
            prop_eq!(parsed[0].id.as_deref(), Some(uc.as_str()));
            prop_eq!(track_info_pb::artist_id_of(&run).as_deref(), Some(uc.as_str()));
            Ok(())
        },
    );
}

/// B04: Menu target priority over byline, iconless `pageType` resolution, and ARTIST > USER_CHANNEL.
#[test]
fn prop_b04_menu_priority_iconless_and_byline_artist_ranking() {
    forall(
        "b04_menu_and_byline_priority",
        400,
        |rng| {
            let menu_album = rng.album_browse_id();
            let byline_album = rng.album_browse_id();
            let menu_artist = rng.uc_artist_id();
            let oac_artist = rng.uc_artist_id();
            let chan_artist = rng.uc_artist_id();
            let chan_first = rng.gen_bool();
            let has_menu = rng.gen_bool();
            let use_mpla = rng.gen_bool();
            (
                menu_album,
                byline_album,
                menu_artist,
                oac_artist,
                chan_artist,
                chan_first,
                has_menu,
                use_mpla,
            )
        },
        no_shrink,
        |(
            menu_album,
            byline_album,
            menu_artist,
            oac_artist,
            chan_artist,
            chan_first,
            has_menu,
            use_mpla,
        )| {
            let raw_oac = if *use_mpla {
                format!("MPLA{oac_artist}")
            } else {
                oac_artist.clone()
            };
            let run_oac = json!({
                "text": "OAC",
                "navigationEndpoint": mk_browse_endpoint(&raw_oac, Some("MUSIC_PAGE_TYPE_ARTIST"))
            });
            let run_chan = json!({
                "text": "Chan",
                "navigationEndpoint": mk_browse_endpoint(chan_artist, Some("MUSIC_PAGE_TYPE_USER_CHANNEL"))
            });
            let run_alb = json!({
                "text": "Alb",
                "navigationEndpoint": mk_browse_endpoint(byline_album, Some("MUSIC_PAGE_TYPE_ALBUM"))
            });
            let byline = if *chan_first {
                vec![run_chan, run_oac, run_alb]
            } else {
                vec![run_oac, run_chan, run_alb]
            };

            let menu_items = if *has_menu {
                // Iconless items must still resolve via pageType!
                vec![
                    mk_menu_nav_item(None, menu_album, Some("MUSIC_PAGE_TYPE_ALBUM")),
                    mk_menu_nav_item(None, menu_artist, Some("MUSIC_PAGE_TYPE_USER_CHANNEL")),
                ]
            } else {
                vec![]
            };

            let renderer = mk_panel_renderer("vid01234567", menu_items, byline);
            let got_album = music::extract_album_id_from_renderer(&renderer);
            let got_artist = music_pb::extract_artist_id_from_renderer(&renderer);
            if *has_menu {
                prop_eq!(got_album.as_deref(), Some(menu_album.as_str()));
                prop_eq!(got_artist.as_deref(), Some(menu_artist.as_str()));
            } else {
                prop_eq!(got_album.as_deref(), Some(byline_album.as_str()));
                // Regardless of run order, ARTIST strictly outranks USER_CHANNEL.
                prop_eq!(got_artist.as_deref(), Some(oac_artist.as_str()));
            }
            Ok(())
        },
    );
}

/// B05: Podcast `MPSP...` browseIds are NEVER accepted as album or artist regardless of icon/pageType.
#[test]
fn prop_b05_podcast_mpsp_never_misclassified_as_album_or_artist() {
    forall_shrink(
        "b05_podcast_mpsp_rejected",
        500,
        |rng| {
            let mpsp = rng.podcast_mpsp_id();
            let icon = *rng.choose(&["ALBUM", "ARTIST", "MUSIC_ALBUM_ALT"]);
            let page_type = *rng.choose(&[
                "MUSIC_PAGE_TYPE_ALBUM",
                "MUSIC_PAGE_TYPE_ARTIST",
                "MUSIC_PAGE_TYPE_PODCAST_SHOW_DETAIL_PAGE",
            ]);
            (mpsp, icon.to_string(), page_type.to_string())
        },
        |(mpsp, icon, page_type)| {
            prop_check!(!music::is_album_browse_id(mpsp), "MPSP must not be album: {mpsp}");
            prop_eq!(music::normalize_artist_browse_id(mpsp), None);
            let menu = vec![mk_menu_nav_item(Some(icon), mpsp, Some(page_type))];
            prop_eq!(music_pb::album_browse_from_menu(&menu), None);
            prop_eq!(music_pb::artist_browse_from_menu(&menu), None);
            let payload = json!({
                "contents": {
                    "playlistPanelRenderer": {
                        "contents": [{
                            "playlistPanelVideoRenderer": mk_panel_renderer("podVid00001", menu, vec![])
                        }]
                    }
                }
            });
            let info = music_pb::parse_track_menu(&payload, "podVid00001", true);
            prop_eq!(info.album_id, None);
            prop_eq!(info.artist_id, None);
            Ok(())
        },
    );
}

/// B06 & B07 (backend): Logged-out `parse_track_menu` strips account state while preserving album/artist;
/// `track_info::{album_id_of, artist_id_of}` resolves fallback IDs cleanly.
#[test]
fn prop_b06_b07_logged_out_track_menu_strips_account_and_preserves_targets() {
    forall(
        "b06_b07_logged_out_track_menu",
        400,
        |rng| {
            let vid = rng.video_id();
            let album = rng.album_browse_id();
            let artist = if rng.gen_bool() {
                rng.mpla_artist_id()
            } else {
                rng.uc_artist_id()
            };
            let disliked = rng.gen_bool();
            (vid, album, artist, disliked)
        },
        no_shrink,
        |(vid, album, artist, disliked)| {
            let like_status = if *disliked { "DISLIKE" } else { "LIKE" };
            let payload = json!({
                "playerOverlays": {
                    "playerOverlayRenderer": {
                        "actions": [{ "likeButtonRenderer": { "likeStatus": like_status } }]
                    }
                },
                "contents": {
                    "playlistPanelRenderer": {
                        "contents": [{
                            "playlistPanelVideoRenderer": mk_panel_renderer(
                                vid,
                                vec![
                                    mk_menu_nav_item(Some("ALBUM"), album, Some("MUSIC_PAGE_TYPE_ALBUM")),
                                    mk_menu_nav_item(Some("ARTIST"), artist, Some("MUSIC_PAGE_TYPE_ARTIST")),
                                    mk_toggle_item("BOOKMARK", Some("lib_def"), Some("lib_tog")),
                                    mk_toggle_item("KEEP", Some("pin_def"), Some("pin_tog")),
                                ],
                                vec![],
                            )
                        }]
                    }
                }
            });
            let logged_in = music_pb::parse_track_menu(&payload, vid, true);
            let logged_out = music_pb::parse_track_menu(&payload, vid, false);

            prop_eq!(logged_out.album_id, logged_in.album_id);
            prop_eq!(logged_out.artist_id, logged_in.artist_id);
            prop_check!(!logged_out.disliked, "logged-out menu must never report disliked");
            prop_check!(logged_out.library.is_none(), "logged-out menu must strip library toggle");
            prop_check!(logged_out.pin.is_none(), "logged-out menu must strip pin toggle");
            prop_eq!(logged_in.disliked, *disliked);
            prop_check!(logged_in.library.is_some());
            prop_check!(logged_in.pin.is_some());

            // B07 backend fallback run resolvers
            let album_run = json!({ "navigationEndpoint": mk_browse_endpoint(album, Some("MUSIC_PAGE_TYPE_ALBUM")) });
            let artist_run = json!({ "navigationEndpoint": mk_browse_endpoint(artist, Some("MUSIC_PAGE_TYPE_ARTIST")) });
            prop_eq!(track_info_pb::album_id_of(&album_run).as_deref(), Some(album.as_str()));
            prop_eq!(
                track_info_pb::artist_id_of(&artist_run).as_deref(),
                music::normalize_artist_browse_id(artist)
            );
            Ok(())
        },
    );
}

/// B08 (backend) & B47: `parse_home_chips` filters podcast labels, deduplicates, and preserves active params.
#[test]
fn prop_b08_b47_parse_home_chips_filters_podcasts_and_dedups() {
    forall(
        "b08_b47_home_chips",
        400,
        |rng| {
            let active = rng.token_str(4, 16);
            let n = rng.range_usize(1, 10);
            let mut items = Vec::with_capacity(n);
            for _ in 0..n {
                let label = match rng.range_usize(0, 6) {
                    0 => "Podcasts".to_string(),
                    1 => "Podcast".to_string(),
                    2 => "팟캐스트".to_string(),
                    3 => "Energize".to_string(),
                    4 => "Relax".to_string(),
                    _ => format!("Mood_{}", rng.range_usize(0, 5)),
                };
                let params = if rng.gen_bool() {
                    rng.token_str(4, 12)
                } else {
                    String::new()
                };
                let selected = rng.gen_bool();
                let wrong_browse = rng.gen_prob(1, 5);
                items.push((label, params, selected, wrong_browse));
            }
            (active, items)
        },
        no_shrink,
        |(active, items)| {
            let chips_json: Vec<Value> = items
                .iter()
                .map(|(label, params, selected, wrong_browse)| {
                    let bid = if *wrong_browse { "FEmusic_explore" } else { "FEmusic_home" };
                    json!({
                        "chipCloudChipRenderer": {
                            "text": { "runs": [{ "text": label }] },
                            "isSelected": selected,
                            "navigationEndpoint": {
                                "browseEndpoint": { "browseId": bid, "params": params }
                            }
                        }
                    })
                })
                .collect();
            let page = json!({ "chipCloudRenderer": { "chips": chips_json } });
            let parsed = music_pb::parse_home_chips(&page, active);
            let mut labels = HashSet::new();
            for chip in &parsed {
                prop_check!(
                    !matches!(chip.label.as_str(), "팟캐스트" | "Podcasts" | "Podcast"),
                    "podcast chip leaked: {}",
                    chip.label
                );
                prop_check!(labels.insert(chip.label.clone()), "duplicate chip label: {}", chip.label);
                if chip.selected && chip.params.is_empty() {
                    prop_eq!(active.as_str(), "");
                }
            }
            Ok(())
        },
    );
}

/// BE-09: Idempotent `normalize_playlist_id`, `clean_link_id`, and canonical playlist/artist cache keys.
#[test]
fn prop_be09_id_normalization_idempotence_and_canonical_cache_keys() {
    forall(
        "be09_id_normalization_and_cache_keys",
        400,
        |rng| {
            let pl = rng.playlist_id();
            let uc = rng.uc_artist_id();
            let mpla = format!("MPLA{uc}");
            let alb = rng.album_browse_id();
            (pl, uc, mpla, alb)
        },
        no_shrink,
        |(pl, uc, mpla, alb)| {
            // Playlist ID normalization must be strictly idempotent (f(f(x)) == f(x)) and never start with VL.
            let n1 = music::normalize_playlist_id(pl);
            let n2 = music::normalize_playlist_id(n1);
            prop_eq!(n1, n2);
            prop_check!(!n1.starts_with("VL"), "normalize_playlist_id left VL prefix: {n1}");

            // clean_link_id must be idempotent across all 3 MusicLinkKind variants.
            for (kind, raw) in [
                (MusicLinkKind::Playlist, pl.as_str()),
                (MusicLinkKind::Artist, mpla.as_str()),
                (MusicLinkKind::Artist, uc.as_str()),
                (MusicLinkKind::Album, alb.as_str()),
            ] {
                let c1 = music_pb::clean_link_id(kind, raw);
                let c2 = music_pb::clean_link_id(kind, c1);
                prop_eq!(c1, c2, "clean_link_id not idempotent for {kind:?} on '{raw}'");
            }

            // MusicService canonical cache patching/forgetting across VLPL/PL and MPLAUC/UC aliases.
            let dir = std::env::temp_dir().join(format!(
                "melodesk-prop-be09-{}-{}",
                std::process::id(),
                uc
            ));
            let svc = MusicService::new(Arc::new(InnerTube::new(
                reqwest::Client::new(),
                AccountManager::new(dir.clone()),
            )));
            let canonical_pl = n1.to_string();
            let vl_pl = format!("VL{canonical_pl}");
            music_pb::service_cache_insert(
                &svc,
                format!("playlist:{canonical_pl}"),
                Arc::new(StoredCollection {
                    collection: Arc::new(MusicCollection {
                        kind: CollectionKind::Playlist,
                        id: canonical_pl.clone(),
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
            svc.patch_playlist(&vl_pl, |p| p.title = "Patched".into());
            let mut saw_patched = false;
            svc.patch_playlist(&canonical_pl, |p| saw_patched = p.title == "Patched");
            prop_check!(saw_patched, "VL-prefixed patch_playlist must hit canonical playlist key");
            svc.forget_playlist(&vl_pl);
            prop_check!(
                !music_pb::service_cache_contains(&svc, &format!("playlist:{canonical_pl}")),
                "VL-prefixed forget_playlist must evict canonical playlist key"
            );

            music_pb::service_cache_insert(
                &svc,
                format!("artist:{uc}"),
                Arc::new(MusicArtist {
                    id: uc.clone(),
                    name: "A".into(),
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
            svc.patch_artist(mpla, |a| a.subscribed = Some(false));
            let mut saw_unsub = false;
            svc.patch_artist(uc, |a| saw_unsub = a.subscribed == Some(false));
            prop_check!(saw_unsub, "MPLAUC patch_artist must update canonical UC artist cache");
            let _ = std::fs::remove_dir_all(&dir);
            Ok(())
        },
    );
}

// ============================================================================
// A5: Typed zero-copy serde parsers vs `Value` oracle parity
// ============================================================================

/// A5: Single-pass borrowed serde parsers for `/next`, `/player`, `/browse` (album, playlist,
/// continuation) and `deserialize_pruned_value` match reference `serde_json::Value` parsing.
#[test]
fn prop_a5_typed_serde_parsers_match_value_oracle() {
    forall(
        "a5_typed_serde_value_parity",
        300,
        |rng| {
            let n_tracks = rng.range_usize(1, 8);
            let mut items: Vec<(String, String, String, String, bool)> = Vec::with_capacity(n_tracks);
            for i in 0..n_tracks {
                let vid = if i > 0 && rng.gen_prob(1, 5) {
                    // intentional duplicate to verify dedup parity
                    items[0].0.clone()
                } else {
                    rng.video_id()
                };
                let title = format!("Track {} {}", i, rng.unicode_str(8).replace(['\n', '\r'], ""));
                let artist = format!("Art {}", rng.alnum_str(2, 8));
                let mins = rng.range_u64(0, 12);
                let secs = rng.range_u64(0, 59);
                let dur_str = format!("{mins}:{secs:02}");
                let wrapped = rng.gen_bool();
                items.push((vid, title, artist, dur_str, wrapped));
            }
            let exclude_first = rng.gen_bool();
            let player_len_as_str = rng.gen_bool();
            let player_dur = rng.range_u64(0, 100_000);
            let cont_tok = rng.token_str(12, 30);
            (items, exclude_first, player_len_as_str, player_dur, cont_tok)
        },
        no_shrink,
        |(items, exclude_first, player_len_as_str, player_dur, cont_tok)| {
            // 1. /next panel tracks parity: `parse_panel_tracks_bytes` vs `parse_panel_tracks(&Value)`
            let panel_contents: Vec<Value> = items
                .iter()
                .map(|(vid, title, artist, dur_str, wrapped)| {
                    let renderer = json!({
                        "videoId": vid,
                        "title": { "runs": [{ "text": title }] },
                        "longBylineText": { "runs": [{ "text": artist }, { "text": " • " }, { "text": "Album" }] },
                        "lengthText": { "runs": [{ "text": dur_str }] },
                        "trackingParams": "NOISE_TRACKING_PARAM_XYZ",
                        "accessibility": { "accessibilityData": { "label": "noise" } },
                    });
                    if *wrapped {
                        json!({
                            "playlistPanelVideoWrapperRenderer": {
                                "primaryRenderer": { "playlistPanelVideoRenderer": renderer }
                            }
                        })
                    } else {
                        json!({ "playlistPanelVideoRenderer": renderer })
                    }
                })
                .collect();
            let next_doc = json!({
                "responseContext": { "serviceTrackingParams": [{"a": 1}] },
                "frameworkUpdates": { "entityBatchUpdate": {} },
                "contents": {
                    "playlistPanelRenderer": {
                        "contents": panel_contents
                    }
                }
            });
            let next_bytes = serde_json::to_vec(&next_doc).unwrap();
            let exclude = if *exclude_first {
                Some(items[0].0.as_str())
            } else {
                None
            };
            let fast = music_pb::parse_panel_tracks_bytes(&next_bytes, exclude)
                .map_err(|e| format!("parse_panel_tracks_bytes failed: {e}"))?;
            let oracle_panel = &next_doc["contents"]["playlistPanelRenderer"];
            let oracle = music_pb::parse_panel_tracks(oracle_panel, exclude);
            prop_eq!(fast.as_deref(), Some(oracle.as_slice()));

            // 2. deserialize_pruned_value strips noise keys while preserving payload keys
            let pruned = innertube::deserialize_pruned_value(&next_bytes)
                .map_err(|e| format!("deserialize_pruned_value failed: {e}"))?;
            prop_check!(pruned.get("responseContext").is_none());
            prop_check!(pruned.get("frameworkUpdates").is_none());
            let pruned_oracle =
                music_pb::parse_panel_tracks(&pruned["contents"]["playlistPanelRenderer"], exclude);
            prop_eq!(pruned_oracle, oracle);

            // 3. /player PlayerBasicPayload parity vs Value
            let len_val = if *player_len_as_str {
                Value::String(player_dur.to_string())
            } else {
                json!(*player_dur)
            };
            let player_doc = json!({
                "adPlacements": [1, 2, 3],
                "playerAds": [],
                "videoDetails": {
                    "videoId": items[0].0,
                    "shortDescription": items[0].1,
                    "lengthSeconds": len_val,
                }
            });
            let player_bytes = serde_json::to_vec(&player_doc).unwrap();
            let (p_vid, p_desc, p_dur) = track_info_pb::parse_player_basic_bytes(&player_bytes)
                .map_err(|e| format!("parse_player_basic_bytes failed: {e}"))?;
            prop_eq!(p_vid, items[0].0);
            prop_eq!(p_desc.as_deref(), Some(items[0].1.as_str()));
            prop_eq!(p_dur, *player_dur);

            // 4. /browse album & playlist Page 1 + continuation parity vs collect_tracks(&Value)
            let row_nodes: Vec<Value> = items
                .iter()
                .map(|(vid, title, artist, dur_str, _)| {
                    json!({
                        "musicResponsiveListItemRenderer": {
                            "playlistItemData": { "videoId": vid },
                            "flexColumns": [
                                {
                                    "musicResponsiveListItemFlexColumnRenderer": {
                                        "text": { "runs": [{ "text": title, "navigationEndpoint": { "watchEndpoint": { "videoId": vid } } }] }
                                    }
                                },
                                {
                                    "musicResponsiveListItemFlexColumnRenderer": {
                                        "text": { "runs": [{ "text": artist }] }
                                    }
                                }
                            ],
                            "fixedColumns": [
                                {
                                    "musicResponsiveListItemFixedColumnRenderer": {
                                        "text": { "runs": [{ "text": dur_str }] }
                                    }
                                }
                            ],
                            "trackingParams": "NOISE"
                        }
                    })
                })
                .collect();
            let mut oracle_rows = Vec::new();
            let mut oracle_seen = HashSet::new();
            music::collect_tracks(&mut oracle_rows, &mut oracle_seen, &row_nodes, "FallbackArt");

            let album_browse = json!({
                "responseContext": { "ignored": true },
                "contents": {
                    "musicShelfRenderer": {
                        "contents": row_nodes
                    }
                }
            });
            let album_bytes = serde_json::to_vec(&album_browse).unwrap();
            let fast_album =
                music_pb::parse_collection_browse_album_tracks(&album_bytes, "FallbackArt")
                    .map_err(|e| format!("album browse failed: {e}"))?;
            prop_eq!(fast_album, oracle_rows);

            let playlist_browse = json!({
                "contents": {
                    "musicPlaylistShelfRenderer": {
                        "contents": row_nodes,
                        "continuations": [{ "nextContinuationData": { "continuation": cont_tok } }]
                    }
                }
            });
            let pl_bytes = serde_json::to_vec(&playlist_browse).unwrap();
            let (fast_pl, fast_cont, _) = music_pb::parse_collection_browse_playlist_parts(&pl_bytes)
                .map_err(|e| format!("playlist browse failed: {e}"))?;
            let mut oracle_pl = Vec::new();
            for row in &row_nodes {
                music::collect_tracks(&mut oracle_pl, &mut HashSet::new(), std::slice::from_ref(row), "");
            }
            prop_eq!(fast_pl, oracle_pl);
            prop_eq!(fast_cont.as_deref(), Some(cont_tok.as_str()));

            // Continuation bytes parity
            let cont_doc = json!({
                "continuationContents": {
                    "musicPlaylistShelfContinuation": {
                        "contents": row_nodes,
                        "continuations": [{ "nextContinuationData": { "continuation": cont_tok } }]
                    }
                }
            });
            let cont_bytes = serde_json::to_vec(&cont_doc).unwrap();
            let mut cont_tracks = Vec::new();
            let (had_items, next_c) = music_pb::parse_playlist_continuation_bytes(
                &cont_bytes,
                &mut cont_tracks,
            )
            .map_err(|e| format!("continuation failed: {e}"))?;
            prop_check!(had_items);
            prop_eq!(cont_tracks, oracle_pl);
            prop_eq!(next_c.as_deref(), Some(cont_tok.as_str()));
            Ok(())
        },
    );
}

// ============================================================================
// BE-01, BE-02, BE-03, BE-04, B41, A2: Cache, SessionCache & Single-Flight
// ============================================================================

/// BE-04: `MemCacheState` maintains `entries.len() == order.len() <= 256` with exact bijection
/// across random `insert`/`get`/`remove`/`prune` sequences.
#[test]
fn prop_be04_mem_cache_bijection_and_capacity_state_machine() {
    #[derive(Clone, Debug)]
    enum Op {
        Insert(u16, u64, u64), // key_idx, val, ttl
        Get(u16),
        Remove(u16),
        Prune,
        Tick(u64),
    }
    forall(
        "be04_mem_cache_ops",
        300,
        |rng| {
            let n = rng.range_usize(10, 400);
            let mut ops = Vec::with_capacity(n);
            for _ in 0..n {
                let op = match rng.range_usize(0, 10) {
                    0..=5 => Op::Insert(rng.range_u16(0, 320), rng.next_u64(), rng.range_u64(0, 50)),
                    6 | 7 => Op::Get(rng.range_u16(0, 320)),
                    8 => Op::Remove(rng.range_u16(0, 320)),
                    _ => if rng.gen_bool() { Op::Prune } else { Op::Tick(rng.range_u64(1, 20)) },
                };
                ops.push(op);
            }
            ops
        },
        no_shrink,
        |ops| {
            let mut cache = cache_pb::TestMemCache::new();
            let mut now = 1_000u64;
            for op in ops {
                match *op {
                    Op::Insert(k, v, ttl) => {
                        let key = format!("k{k}");
                        cache.insert(&key, v, now.saturating_add(ttl), now);
                    }
                    Op::Get(k) => {
                        let key = format!("k{k}");
                        let _ = cache.get(&key, now);
                    }
                    Op::Remove(k) => {
                        let key = format!("k{k}");
                        cache.remove(&key);
                    }
                    Op::Prune => cache.prune(now),
                    Op::Tick(dt) => now = now.saturating_add(dt),
                }
                cache.check_bijection()?;
            }
            Ok(())
        },
    );
}

/// BE-03: `clamp_expires` prevents `u64 -> i64` wraparound so L1 and SQLite L2 always agree on TTL liveness.
#[test]
fn prop_be03_ttl_clamp_prevents_l1_l2_split_brain() {
    forall_shrink(
        "be03_clamp_expires",
        600,
        |rng| (rng.edge_u64(), rng.edge_u64()),
        |&(now_u64, keep_ms)| {
            let (exp_u64, exp_i64) = cache_pb::clamp_expires(now_u64, keep_ms);
            prop_check!(exp_u64 <= i64::MAX as u64, "exp_u64 exceeded i64::MAX: {exp_u64}");
            prop_check!(exp_i64 >= 0, "exp_i64 wrapped negative: {exp_i64}");
            prop_eq!(exp_u64, exp_i64 as u64);
            if now_u64 < i64::MAX as u64 && keep_ms > 0 {
                let now_i64 = now_u64 as i64;
                prop_eq!(exp_u64 > now_u64, exp_i64 > now_i64, "L1/L2 liveness diverged");
                prop_check!(exp_i64 > now_i64, "positive TTL must be live in SQLite");
            }
            Ok(())
        },
    );
}

/// BE-01, BE-03, B41, A2: `LookupCache` single-flight leader cancellation never deadlocks,
/// typed L1 hits return identical `Arc`, `keep_ms == 0` never persists, `remove()` clears both L1/L2,
/// and corrupt SQLite JSON returns `None` without panic.
#[tokio::test]
async fn prop_be01_b41_a2_lookup_cache_single_flight_l1_l2_and_cancel() {
    forall_async(
        "be01_b41_a2_lookup_cache",
        40,
        |rng| {
            let key = format!("k_{}", rng.alnum_str(3, 12));
            let val = rng.unicode_str(24);
            let ttl = if rng.gen_prob(1, 3) {
                u64::MAX // BE-03 huge TTL
            } else {
                rng.range_u64(10_000, 1_000_000)
            };
            let corrupt = rng.ascii_str(32);
            (key, val, ttl, corrupt)
        },
        no_shrink,
        |(key, val, ttl, corrupt)| {
            let key = key.clone();
            let val = val.clone();
            let ttl = *ttl;
            let corrupt = corrupt.clone();
            async move {
                let db = Arc::new(Database::open_in_memory().map_err(|e| e.to_string())?);
                let cache = Arc::new(LookupCache::new(Arc::clone(&db)));

                // keep_ms == 0 never persists
                cache.set_json(&format!("{key}_zero"), &val, 0);
                prop_eq!(cache.get_json::<String>(&format!("{key}_zero")), None);

                // Huge TTL (BE-03) + A2 typed L1 zero-reparse (`Arc::ptr_eq`)
                cache.set_json(&key, &val, ttl);
                let a1 = cache.get_arc::<String>(&key).ok_or("missing L1 after set")?;
                let a2 = cache.get_arc::<String>(&key).ok_or("missing L1 second get")?;
                prop_check!(Arc::ptr_eq(&a1, &a2), "A2: hot L1 hit must reuse exact Arc");
                prop_eq!(a1.as_ref(), &val);

                // Cold cache reads same value from SQLite L2 (BE-03: no split-brain even for u64::MAX)
                let cold = LookupCache::new(Arc::clone(&db));
                prop_eq!(cold.get_json::<String>(&key), Some(val.clone()));

                // remove() removes from both L1 and SQLite L2 (verified on fresh L2 reader)
                cache.remove(&key);
                prop_eq!(cache.get_json::<String>(&key), None);
                let cold2 = LookupCache::new(Arc::clone(&db));
                prop_eq!(cold2.get_json::<String>(&key), None);

                // Corrupt SQLite JSON fails closed (`None`, no panic)
                let bad_key = format!("{key}_corrupt");
                let broken_json = format!("{{not-json-{corrupt}");
                db.with_conn(|conn| {
                    conn.execute(
                        "insert or replace into lookup_cache (key, value, expires_at) values (?1, ?2, ?3)",
                        rusqlite::params![&bad_key, &broken_json, i64::MAX],
                    )?;
                    Ok(())
                })
                .map_err(|e| e.to_string())?;
                prop_eq!(cold2.get_json::<String>(&bad_key), None);

                // BE-01 / B41: Cancelled leader wakes waiter without deadlock
                let sf_key = format!("{key}_sf");
                let entered = Arc::new(tokio::sync::Notify::new());
                let c1 = Arc::clone(&cache);
                let k1 = sf_key.clone();
                let ent1 = Arc::clone(&entered);
                let leader = tokio::spawn(async move {
                    let _ = c1
                        .cached::<Option<String>, _, _>(
                            &k1,
                            || async move {
                                ent1.notify_one();
                                tokio::time::sleep(Duration::from_secs(30)).await;
                                Ok(Some("never".to_string()))
                            },
                            |_| 60_000,
                        )
                        .await;
                });
                entered.notified().await;
                let c2 = Arc::clone(&cache);
                let k2 = sf_key.clone();
                let v2 = val.clone();
                let waiter = tokio::spawn(async move {
                    c2.cached::<Option<String>, _, _>(
                        &k2,
                        || async move { Ok(Some(v2)) },
                        |_| 60_000,
                    )
                    .await
                });
                tokio::task::yield_now().await;
                leader.abort();
                let res = tokio::time::timeout(Duration::from_secs(2), waiter)
                    .await
                    .map_err(|_| "waiter deadlocked after leader cancel".to_string())?
                    .map_err(|e| format!("waiter join failed: {e}"))?
                    .map_err(|e| format!("waiter returned err: {e}"))?;
                prop_eq!(res, Some(val));
                Ok(())
            }
        },
    )
    .await;
}

/// BE-02: `SessionCache` enforces monotonic `session_id`, stale requests never wipe or overwrite
/// newer sessions, and dropping a stale leader never deletes a newer leader's `in_flight` entry.
#[tokio::test]
async fn prop_be02_session_cache_monotonic_and_flight_id_isolated() {
    forall_async(
        "be02_session_cache_monotonic",
        50,
        |rng| {
            let sid_old = rng.range_u64(1, 50);
            let sid_new = sid_old + rng.range_u64(1, 50);
            let key = format!("home_{}", rng.range_u8(0, 4));
            let old_val = format!("old_{}", rng.alnum_str(4, 10));
            let new_val = format!("new_{}", rng.alnum_str(4, 10));
            (sid_old, sid_new, key, old_val, new_val)
        },
        no_shrink,
        |(sid_old, sid_new, key, old_val, new_val)| {
            let sid_old = *sid_old;
            let sid_new = *sid_new;
            let key = key.clone();
            let old_val = old_val.clone();
            let new_val = new_val.clone();
            async move {
                let cache = Arc::new(SessionCache::<String>::new(Duration::from_secs(60), 32));
                let started_old = Arc::new(tokio::sync::Notify::new());
                let release_old = Arc::new(tokio::sync::Notify::new());

                // 1. Start old session leader and pause mid-flight.
                let c1 = Arc::clone(&cache);
                let k1 = key.clone();
                let ov = old_val.clone();
                let s1 = Arc::clone(&started_old);
                let r1 = Arc::clone(&release_old);
                let old_task = tokio::spawn(async move {
                    c1.get_or_load(sid_old, &k1, || async move {
                        s1.notify_one();
                        r1.notified().await;
                        Ok((ov, true))
                    })
                    .await
                });
                started_old.notified().await;

                // 2. Advance to newer session and populate cache.
                let nv = new_val.clone();
                let got_new = cache
                    .get_or_load(sid_new, &key, || async move { Ok((nv, true)) })
                    .await
                    .map_err(|e| e.to_string())?;
                prop_eq!(got_new, new_val);

                // 3. Complete stale old leader — it MUST NOT wipe or overwrite sid_new's entry!
                release_old.notify_one();
                let got_old = old_task
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())?;
                prop_eq!(got_old, old_val);

                prop_check!(
                    cache.contains_for_session(sid_new, &key),
                    "stale session {sid_old} wiped newer session {sid_new}"
                );
                let reads = Arc::new(AtomicUsize::new(0));
                let r_cnt = Arc::clone(&reads);
                let cached = cache
                    .get_or_load(sid_new, &key, || async move {
                        r_cnt.fetch_add(1, Ordering::SeqCst);
                        Ok(("reloaded".to_string(), true))
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                prop_eq!(cached, new_val);
                prop_eq!(reads.load(Ordering::SeqCst), 0, "stale leader evicted valid new entry");

                // 4. Stale session request after sid_new MUST bypass cache without regressing session.
                let stale_bypass = cache
                    .get_or_load(sid_old, &key, || async move { Ok(("bypass".to_string(), true)) })
                    .await
                    .map_err(|e| e.to_string())?;
                prop_eq!(stale_bypass, "bypass");
                prop_check!(
                    cache.contains_for_session(sid_new, &key),
                    "stale bypass regressed session_id"
                );
                Ok(())
            }
        },
    )
    .await;
}

// ============================================================================
// B1, B44, BE-05, BE-06: Lyrics Parsing, `match_key`, Shifting & Timed Ingestion
// ============================================================================

/// B1 & B44: `match_key` single-pass ASCII/Hangul/CJK fast-path matches full NFKC + regex oracle
/// across arbitrary Unicode strings (including Hangul, CJK, Kana, fullwidth, emoji, combining marks).
#[test]
fn prop_b1_b44_match_key_fast_path_matches_nfkc_regex_oracle() {
    forall_shrink(
        "b1_match_key_oracle",
        600,
        |rng| rng.unicode_str(48),
        |input| {
            let fast = lyrics_pb::match_key(input);
            let oracle = reference_match_key(input);
            prop_eq!(fast, oracle, "match_key diverged from NFKC+regex oracle on {input:?}");
            Ok(())
        },
    );
}

/// B44 & BE-06: LRC parser enforces `<= MAX_LYRIC_LINES`, `[0, MAX_LYRIC_MS]`, strict monotonic
/// `start_ms`, `start_ms < end_ms <= next.start_ms`, and zero panics across arbitrary UTF-8 / tag floods.
#[test]
fn prop_b44_be06_lrc_parser_bounds_monotonicity_and_zero_regex_scanners() {
    forall_shrink(
        "b44_be06_lrc_parser",
        500,
        |rng| rng.lrc_document(40),
        |doc| {
            let lines = lyrics_pb::parse_lrc(doc);
            prop_check!(
                lines.len() <= lyrics_pb::MAX_LYRIC_LINES,
                "exceeded MAX_LYRIC_LINES: {}",
                lines.len()
            );
            for (i, line) in lines.iter().enumerate() {
                prop_check!(
                    (0..=MAX_LYRIC_MS).contains(&line.start_ms),
                    "start_ms out of bounds: {}",
                    line.start_ms
                );
                if let Some(end) = line.end_ms {
                    prop_check!(
                        end > line.start_ms && end <= MAX_LYRIC_MS,
                        "invalid end_ms {end} for start_ms {}",
                        line.start_ms
                    );
                }
                if i > 0 {
                    let prev = &lines[i - 1];
                    prop_check!(
                        prev.start_ms < line.start_ms,
                        "non-increasing start_ms: {} vs {}",
                        prev.start_ms,
                        line.start_ms
                    );
                    if let Some(prev_end) = prev.end_ms {
                        prop_check!(
                            prev_end <= line.start_ms,
                            "overlapping span: prev_end={prev_end} > next_start={}",
                            line.start_ms
                        );
                    }
                }
            }
            // Exercise zero-regex helpers on every line — must never panic on UTF-8 boundaries.
            for raw_line in doc.lines() {
                let _ = lyrics_pb::parse_time_tag(raw_line);
                let _ = lyrics_pb::is_lrc_header(raw_line);
                let _ = lyrics_pb::is_credit_line(raw_line);
            }
            Ok(())
        },
    );
}

/// B44 & BE-05: `try_shift_lyrics_in_place` is atomic, invertible (`shift(-d) o shift(+d) == id`),
/// classifies `Early` vs `Overflow` accurately, and `read_timed_lyrics_page` clamps timestamps to `MAX_LYRIC_MS`.
#[test]
fn prop_be05_b44_lyrics_shift_atomicity_invertibility_and_clamp() {
    forall(
        "be05_b44_lyrics_shift",
        500,
        |rng| {
            let n = rng.range_usize(0, 12);
            let mut lines = Vec::with_capacity(n);
            for i in 0..n {
                let start_ms = if rng.gen_prob(1, 6) {
                    rng.edge_i64().max(0)
                } else {
                    rng.range_i64(0, 5_000_000)
                };
                let end_ms = if rng.gen_bool() {
                    start_ms.checked_add(rng.range_i64(100, 10_000))
                } else {
                    None
                };
                lines.push(LyricLine {
                    start_ms,
                    end_ms,
                    text: format!("Line {i}"),
                    translation: None,
                    stanza: None,
                });
            }
            let delta = rng.edge_i64();
            let raw_timed_ms = rng.edge_i64().max(0);
            (lines, delta, raw_timed_ms)
        },
        no_shrink,
        |(lines, delta, raw_timed_ms)| {
            let orig = lines.clone();
            let mut work = lines.clone();
            match lyrics::try_shift_lyrics_in_place(&mut work, *delta) {
                Ok(()) => {
                    prop_check!(!orig.is_empty());
                    for (o, w) in orig.iter().zip(work.iter()) {
                        prop_eq!(w.start_ms, o.start_ms.checked_add(*delta).unwrap());
                        prop_check!((0..=MAX_SAFE_LYRIC_MS).contains(&w.start_ms));
                        if let Some(oe) = o.end_ms {
                            prop_eq!(w.end_ms, Some(oe.checked_add(*delta).unwrap()));
                            prop_check!((0..=MAX_SAFE_LYRIC_MS).contains(&w.end_ms.unwrap()));
                        }
                    }
                    // Shifting legacy timestamps into the safe range can be valid;
                    // restoring their unsafe original values must still fail.
                    if let Some(neg) = delta.checked_neg() {
                        let back = lyrics::try_shift_lyrics_in_place(&mut work, neg);
                        if orig.iter().all(|l| l.end_ms.unwrap_or(l.start_ms) <= MAX_SAFE_LYRIC_MS) {
                            prop_eq!(back, Ok(()));
                            prop_eq!(work, orig, "shift(-d) o shift(+d) != id");
                        } else {
                            prop_eq!(back, Err(ShiftError::Overflow));
                        }
                    }
                }
                Err(err) => {
                    // Atomicity: on ANY error, lines MUST be 100% unchanged!
                    prop_eq!(work, orig, "failed shift mutated lines partially");
                    if orig.is_empty() {
                        prop_eq!(err, ShiftError::Empty);
                    } else if err == ShiftError::Early {
                        prop_check!(orig.iter().any(|l| i128::from(l.start_ms) + i128::from(*delta) < 0));
                    } else {
                        prop_eq!(err, ShiftError::Overflow);
                        prop_check!(orig.iter().any(|l| {
                            i128::from(l.end_ms.unwrap_or(l.start_ms)) + i128::from(*delta)
                                > i128::from(MAX_SAFE_LYRIC_MS)
                        }));
                    }
                }
            }

            // BE-05: read_timed_lyrics_page clamps huge timestamps to MAX_LYRIC_MS.
            let timed_payload = json!({
                "contents": {
                    "elementRenderer": {
                        "newElement": {
                            "type": {
                                "componentType": {
                                    "model": {
                                        "timedLyricsModel": {
                                            "lyricsData": {
                                                "timedLyricsData": [{
                                                    "lyricLine": "테스트 가사",
                                                    "cueRange": {
                                                        "startTimeMilliseconds": raw_timed_ms.to_string(),
                                                        "endTimeMilliseconds": raw_timed_ms.saturating_add(1000).to_string()
                                                    }
                                                }]
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            });
            if let Some(parsed) = music_lyrics::read_timed_lyrics_page(&timed_payload) {
                for l in &parsed.lines {
                    prop_check!(
                        (0..=MAX_LYRIC_MS).contains(&l.start_ms),
                        "timed lyrics start_ms not clamped: {}",
                        l.start_ms
                    );
                    if let Some(e) = l.end_ms {
                        prop_check!(
                            (0..=MAX_LYRIC_MS).contains(&e),
                            "timed lyrics end_ms not clamped: {e}"
                        );
                    }
                }
            }
            Ok(())
        },
    );
}

// ============================================================================
// A6, BE-04, B43, B44: SQLite `lyrics_store`, `VIDEO_ID_CHECK` & Schema Migration
// ============================================================================

/// A6, BE-04, B43, B44: SQLite `lyrics_history` summary parity vs full `lines`, `list_videos_with_lyrics`
/// limit clamping (incl. `usize::MAX`), duplicate translation save non-archival, `ShiftLyricsResult::Overflow`,
/// and `VIDEO_ID_CHECK` SQL constraint exact equivalence with `models::is_video_id`.
#[test]
fn prop_a6_be04_b43_b44_sqlite_lyrics_history_summary_and_video_id_check() {
    forall(
        "a6_be04_sqlite_lyrics_store",
        50,
        |rng| {
            let vid = rng.video_id();
            let n = rng.range_usize(1, 8);
            let mut lines = Vec::with_capacity(n);
            let mut t = rng.range_i64(0, 10_000);
            for i in 0..n {
                t += rng.range_i64(500, 5000);
                let text = format!("가사 {} {}", i, rng.unicode_str(10).replace('\n', " "));
                let translation = if rng.gen_bool() {
                    Some(format!("tr_{i}"))
                } else {
                    None
                };
                lines.push(LyricLine {
                    start_ms: t,
                    end_ms: Some(t + 400),
                    text,
                    translation,
                    stanza: None,
                });
            }
            let src = *rng.choose(&[
                LyricsSource::Manual,
                LyricsSource::Lrclib,
                LyricsSource::Ytmusic,
                LyricsSource::Netease,
                LyricsSource::Qqmusic,
            ]);
            let maybe_vid = rng.maybe_invalid_video_id();
            (vid, lines, src, maybe_vid)
        },
        no_shrink,
        |(vid, lines, src, maybe_vid)| {
            let db = Database::open_in_memory().map_err(|e| e.to_string())?;

            // BE-04: SQLite VIDEO_ID_CHECK matches models::is_video_id exactly.
            let sql_ok = db
                .with_conn(|conn| {
                    let res = conn.execute(
                        "insert into lyrics (video_id, source, lrclib_id, lines, synced, created_at, updated_at)
                         values (?1, 'manual', null, '[{\"startMs\":0,\"text\":\"x\"}]', 1, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z')",
                        rusqlite::params![maybe_vid],
                    );
                    if res.is_ok() {
                        let _ = conn.execute(
                            "delete from lyrics where video_id = ?1",
                            rusqlite::params![maybe_vid],
                        );
                    }
                    Ok(res.is_ok())
                })
                .map_err(|e| e.to_string())?;
            prop_eq!(
                sql_ok,
                models::is_video_id(maybe_vid),
                "SQLite VIDEO_ID_CHECK disagreed with models::is_video_id on {maybe_vid:?}"
            );

            // Save v1 then save v2 -> v1 is archived into lyrics_history with A6 summary columns.
            let lrclib_id = (*src == LyricsSource::Lrclib).then_some(12345);
            let version = lyrics_store::current_version(&db, vid);
            lyrics_store::save_lyrics(&db, vid, *src, lrclib_id, true, lines.clone(), version)
                .map_err(|e| e.to_string())?;
            let trs: Vec<String> = lines
                .iter()
                .map(|l| l.translation.clone().unwrap_or_default())
                .collect();
            // B44: saving identical translations MUST NOT create a duplicate history row.
            lyrics_store::save_translations(&db, vid, &trs).map_err(|e| e.to_string())?;
            let hist0 = lyrics_store::read_lyrics_history(&db, vid).map_err(|e| e.to_string())?;
            prop_eq!(hist0.len(), 0, "saving unchanged translations archived duplicate history");

            // Now save a changed translation -> creates 1 history entry matching compute_history_summary.
            let changed_trs: Vec<String> = (0..lines.len()).map(|i| format!("changed_{i}")).collect();
            lyrics_store::save_translations(&db, vid, &changed_trs).map_err(|e| e.to_string())?;
            let hist1 = lyrics_store::read_lyrics_history(&db, vid).map_err(|e| e.to_string())?;
            prop_eq!(hist1.len(), 1);
            let (exp_count, exp_tr, exp_preview_json) =
                lyrics_store::compute_history_summary(lines).map_err(|e| e.to_string())?;
            let exp_preview: Vec<LyricLine> =
                serde_json::from_str(&exp_preview_json).map_err(|e| e.to_string())?;
            prop_eq!(hist1[0].line_count as i64, exp_count);
            prop_eq!(hist1[0].translated_count as i64, exp_tr);
            prop_eq!(hist1[0].preview, exp_preview);

            // BE-04 minor: list_videos_with_lyrics with huge usize::MAX must clamp cleanly (not wrap negative).
            let vids_max =
                lyrics_store::list_videos_with_lyrics(&db, usize::MAX).map_err(|e| e.to_string())?;
            prop_check!(vids_max.contains(vid));

            // BE-05: shift_saved_lyrics with positive overflow returns ShiftLyricsResult::Overflow.
            let huge_lines = vec![LyricLine {
                start_ms: i64::MAX - 50,
                end_ms: None,
                text: "edge".into(),
                translation: None,
                stanza: None,
            }];
            let version = lyrics_store::current_version(&db, vid);
            lyrics_store::save_lyrics(&db, vid, LyricsSource::Manual, None, true, huge_lines, version)
                .map_err(|e| e.to_string())?;
            let version = lyrics_store::current_version(&db, vid);
            let shift_res =
                lyrics_store::shift_saved_lyrics(&db, vid, 500, version).map_err(|e| e.to_string())?;
            prop_check!(
                matches!(shift_res, ShiftLyricsResult::Overflow),
                "expected Overflow, got {shift_res:?}"
            );
            Ok(())
        },
    );
}

// ============================================================================
// B45: QQ Music mid validation, deadline fanout, LRCLIB UA
// ============================================================================

/// B45: `is_valid_qq_song_mid` strictly accepts `[A-Za-z0-9_-]{1,64}`, `LRCLIB_UA` matches package version,
/// and `collect_ordered_before` preserves fast results while aborting hung stragglers.
#[tokio::test]
async fn prop_b45_qq_mid_validation_lrclib_ua_and_deadline_fanout() {
    prop_eq_direct_check();
    forall_shrink(
        "b45_qq_song_mid",
        500,
        |rng| match rng.range_usize(0, 5) {
            0 => rng.token_str(1, 64),
            1 => rng.alnum_str(65, 90),
            2 => format!("{}&inject=1", rng.alnum_str(1, 12)),
            3 => rng.ascii_str(24),
            _ => rng.unicode_str(20),
        },
        |mid| {
            let expected = (1..=64).contains(&mid.len())
                && mid
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
            prop_eq!(lyrics_providers::is_valid_qq_song_mid(mid), expected);
            Ok(())
        },
    );

    forall_async(
        "b45_deadline_fanout",
        25,
        |rng| {
            let count = rng.range_usize(2, 7);
            let mut flags = Vec::with_capacity(count);
            for _ in 0..count {
                flags.push(rng.gen_bool()); // true = fast, false = hung straggler
            }
            flags
        },
        no_shrink,
        |flags| {
            let flags = flags.clone();
            async move {
                let mut set: JoinSet<(usize, Option<usize>)> = JoinSet::new();
                let mut expected_fast = Vec::new();
                for (i, &is_fast) in flags.iter().enumerate() {
                    if is_fast {
                        expected_fast.push(i);
                        set.spawn(async move { (i, Some(i)) });
                    } else {
                        set.spawn(async move {
                            tokio::time::sleep(Duration::from_secs(30)).await;
                            (i, Some(i))
                        });
                    }
                }
                let deadline = tokio::time::Instant::now() + Duration::from_millis(35);
                let got = lp_pb::collect_ordered_before(&mut set, flags.len(), deadline).await;
                prop_eq!(got, expected_fast);
                Ok(())
            }
        },
    )
    .await;
}

fn prop_eq_direct_check() {
    assert_eq!(
        lrclib_pb::LRCLIB_UA,
        format!("MeloDesk/{}", env!("CARGO_PKG_VERSION"))
    );
}

// ============================================================================
// BE-07 & B46: RFC3339 calendar math + SQLite lexical monotonicity + continuation tokens
// ============================================================================

/// BE-07 & B46: `format_unix_ms_iso` produces exact 4-digit-year RFC3339 UTC strings that round-trip
/// through an independent Gregorian inverse, clamp at `MAX_RFC3339_UNIX_MS` (preserving SQLite
/// lexical ordering), and `is_continuation_token` strictly validates safe ASCII tokens.
#[test]
fn prop_be07_b46_rfc3339_bounds_calendar_and_continuation_tokens() {
    forall_shrink(
        "be07_b46_format_unix_ms_iso",
        600,
        |rng| {
            let a = if rng.gen_prob(1, 3) {
                rng.edge_u64()
            } else {
                rng.range_u64(0, models_pb::MAX_RFC3339_UNIX_MS)
            };
            let b = if rng.gen_prob(1, 3) {
                rng.edge_u64()
            } else {
                rng.range_u64(0, models_pb::MAX_RFC3339_UNIX_MS)
            };
            (a, b)
        },
        |&(a, b)| {
            let iso_a = models_pb::format_unix_ms_iso(a);
            let iso_b = models_pb::format_unix_ms_iso(b);
            prop_eq!(iso_a.len(), 24, "must stay 4-digit RFC3339: '{iso_a}'");
            prop_eq!(iso_b.len(), 24, "must stay 4-digit RFC3339: '{iso_b}'");
            let parsed_a = parse_rfc3339_utc_to_unix_ms(&iso_a)?;
            let parsed_b = parse_rfc3339_utc_to_unix_ms(&iso_b)?;
            prop_eq!(parsed_a, a.min(models_pb::MAX_RFC3339_UNIX_MS));
            prop_eq!(parsed_b, b.min(models_pb::MAX_RFC3339_UNIX_MS));
            // Lexical order == numeric order (clamped) — guarantees SQLite ORDER BY updated_at DESC!
            prop_eq!(
                iso_a.cmp(&iso_b),
                a.min(models_pb::MAX_RFC3339_UNIX_MS)
                    .cmp(&b.min(models_pb::MAX_RFC3339_UNIX_MS)),
                "lexical order mismatch for {a} vs {b}"
            );
            Ok(())
        },
    );

    forall_shrink(
        "b46_is_continuation_token",
        500,
        |rng| match rng.range_usize(0, 5) {
            0 => rng.token_str(1, 64),
            1 => format!("{}+/{}%3D%3D", rng.token_str(2, 16), rng.token_str(2, 16)),
            2 => rng.ascii_str(40),
            3 => "A".repeat(rng.range_usize(3995, 4020)),
            _ => rng.unicode_str(24),
        },
        |tok| {
            let expected = (1..=4000).contains(&tok.len())
                && tok.bytes().all(|b| {
                    b.is_ascii_alphanumeric()
                        || matches!(b, b'_' | b'%' | b'=' | b'.' | b'-' | b'+' | b'/')
                });
            prop_eq!(models::is_continuation_token(tok), expected);
            Ok(())
        },
    );
}

// ============================================================================
// BE-14 & B17: Search page bounds & IPC numeric/validation/channel isolation
// ============================================================================

/// BE-14 & B17: `compute_page_bounds` never panics or inverts slices; `json_as_exact_i64` rejects
/// `2^63` off-by-1 saturation; `read_volume` is monotonic in `[0,100]`; shift delta handles `i64::MIN`;
/// EQ bands, crossfade, and mini-window channel/label guards enforce exact allowlists.
#[test]
fn prop_be14_b17_search_page_bounds_and_ipc_validators() {
    forall_shrink(
        "be14_search_compute_page_bounds",
        600,
        |rng| {
            let hits_len = match rng.range_usize(0, 4) {
                0 => 0,
                1 => rng.range_usize(0, search_pb::MAX_RESULTS + 20),
                2 => usize::MAX - rng.range_usize(0, 10),
                _ => rng.range_usize(0, 500),
            };
            let offset = match rng.range_usize(0, 4) {
                0 => 0,
                1 => rng.range_usize(0, search_pb::MAX_RESULTS + 30),
                2 => usize::MAX - rng.range_usize(0, 10),
                _ => rng.range_usize(0, 400),
            };
            let limit = match rng.range_usize(0, 4) {
                0 => 0,
                1 => rng.range_usize(1, 50),
                2 => usize::MAX,
                _ => rng.range_usize(1, 300),
            };
            (hits_len, offset, limit, rng.gen_bool())
        },
        |&(hits_len, offset, limit, has_cont)| {
            let (start, stop, has_more) =
                search_pb::compute_page_bounds(hits_len, offset, limit, has_cont);
            prop_check!(start <= stop, "slice inverted: start={start} > stop={stop}");
            prop_check!(stop <= hits_len, "stop={stop} > hits_len={hits_len}");
            prop_check!(stop <= search_pb::MAX_RESULTS, "stop={stop} > MAX_RESULTS");
            if offset.saturating_add(limit) >= search_pb::MAX_RESULTS {
                prop_check!(!has_more, "has_more must be false at/beyond MAX_RESULTS");
            }
            Ok(())
        },
    );

    forall(
        "be14_b17_ipc_numeric_and_guards",
        600,
        |rng| {
            let u = rng.edge_u64();
            let i = rng.edge_i64();
            let f1 = rng.adversarial_f64();
            let f2 = rng.adversarial_f64();
            let eq = [
                rng.adversarial_f32(),
                rng.adversarial_f32(),
                rng.adversarial_f32(),
                rng.adversarial_f32(),
                rng.adversarial_f32(),
            ];
            (u, i, f1, f2, eq)
        },
        no_shrink,
        |&(u, i, f1, f2, eq)| {
            // BE-14: json_as_exact_i64 must reject u > i64::MAX (especially 2^63 = i64::MAX + 1!)
            let uv = json!(u);
            if u > i64::MAX as u64 {
                prop_eq!(ipc_pb::json_as_exact_i64(&uv), None, "u64 {u} must not saturate to i64::MAX");
            } else {
                prop_eq!(ipc_pb::json_as_exact_i64(&uv), Some(u as i64));
            }
            prop_eq!(ipc_pb::json_as_exact_i64(&json!(i)), Some(i));

            // BE-14: read_volume monotonic & clamped in [0, 100], never blasts 0.5 -> 100.
            let v1_json = serde_json::Number::from_f64(f1).map(Value::Number).unwrap_or(Value::Null);
            let v2_json = serde_json::Number::from_f64(f2).map(Value::Number).unwrap_or(Value::Null);
            let r1 = ipc_pb::read_volume(&v1_json);
            let r2 = ipc_pb::read_volume(&v2_json);
            if f1.is_finite() {
                let vol1 = r1.map_err(|e| format!("finite {f1} failed: {e}"))?;
                prop_check!(vol1 <= 100);
                prop_eq!(vol1, f1.clamp(0.0, 100.0).round() as u8);
                if f2.is_finite() {
                    let vol2 = r2.map_err(|e| format!("finite {f2} failed: {e}"))?;
                    if f1 <= f2 {
                        prop_check!(vol1 <= vol2, "volume not monotonic: {f1}->{vol1}, {f2}->{vol2}");
                    }
                }
            } else {
                prop_check!(r1.is_err(), "non-finite volume must fail");
            }

            // B17: shift delta & lrclib id (including i64::MIN without panic)
            let expected_shift = i != 0 && i.unsigned_abs() <= MAX_SHIFT_MS as u64;
            prop_eq!(ipc_pb::is_valid_shift_delta(i), expected_shift);
            prop_eq!(ipc_pb::is_valid_lrclib_id(i), i > 0);

            // B17: read_crossfade_seconds accepts iff integer in 0..=12
            let cf = ipc_pb::read_crossfade_seconds(&json!(i));
            if (0..=12).contains(&i) {
                prop_eq!(cf.ok(), Some(i as u8));
            } else {
                prop_check!(cf.is_err());
            }

            // B17: read_eq_bands rejects non-finite and clamps finite to [-12, 12]
            let all_finite = eq.iter().all(|x| x.is_finite());
            let eq_val = Value::Array(
                eq.iter()
                    .map(|&x| {
                        serde_json::Number::from_f64(f64::from(x))
                            .map(Value::Number)
                            .unwrap_or(Value::Null)
                    })
                    .collect(),
            );
            let eq_res = ipc_pb::read_eq_bands(&eq_val);
            if all_finite {
                let parsed = eq_res.map_err(|e| format!("finite eq failed: {e}"))?;
                for b in parsed {
                    prop_check!((-12.0..=12.0).contains(&b) && b.is_finite());
                }
            } else {
                prop_check!(eq_res.is_err(), "non-finite eq must be rejected");
            }

            // B17: mini-window channel & label isolation
            for priv_ch in [
                "account:login",
                "account:disconnect",
                "library:setLiked",
                "app:installUpdate",
                "music:homeMore",
                "window:close",
            ] {
                prop_check!(!ipc_pb::is_mini_allowed_channel(priv_ch));
            }
            prop_check!(ipc_pb::is_mini_ready_label("mini-player"));
            prop_check!(!ipc_pb::is_mini_ready_label("mini-queue"));
            prop_check!(ipc_pb::is_mini_queue_ready_label("mini-queue"));
            prop_check!(!ipc_pb::is_mini_queue_ready_label("mini-player"));
            Ok(())
        },
    );
}

// ============================================================================
// BE-11: RAII `AtomicFlagGuard` cancellation & panic safety
// ============================================================================

/// BE-11: `AtomicFlagGuard` enforces mutual exclusion while held and ALWAYS resets the flag on drop
/// (normal exit, early return, future cancellation, or unwind panic).
#[test]
fn prop_be11_atomic_flag_guard_releases_on_normal_and_panic_drop() {
    forall_shrink(
        "be11_atomic_flag_guard",
        300,
        |rng| rng.range_usize(1, 20),
        |&iters| {
            let flag = Arc::new(AtomicBool::new(false));
            for _ in 0..iters {
                {
                    let _g = AtomicFlagGuard::try_acquire(&flag).ok_or("must acquire free flag")?;
                    prop_check!(
                        AtomicFlagGuard::try_acquire(&flag).is_none(),
                        "double acquire must fail"
                    );
                }
                prop_check!(!flag.load(Ordering::SeqCst), "flag remained wedged after drop");
            }
            Ok(())
        },
    );

    // Unwind panic safety check
    let flag = Arc::new(AtomicBool::new(false));
    for _ in 0..5 {
        let f = Arc::clone(&flag);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _g = AtomicFlagGuard::try_acquire(&f).expect("must acquire free flag");
            assert!(AtomicFlagGuard::try_acquire(&f).is_none());
            panic!("BE-11 simulated cancel/unwind");
        }));
        assert!(!flag.load(Ordering::SeqCst));
    }
}

// ============================================================================
// B47: `toggle_of`, `moved_to`, `find_playlist_video_continuation`, `forget_shelves`, `is_browsable_id`
// ============================================================================

/// B47: `toggle_of` skips tokenless icons, `moved_to` preserves track multiset and anchor placement,
/// `find_playlist_video_continuation` ignores sidebar continuations, `forget_shelves` preserves
/// playlist/library entries, and `is_browsable_id` matches the exact prefix spec.
#[test]
fn prop_b47_music_and_library_parser_invariants() {
    forall(
        "b47_music_library_invariants",
        400,
        |rng| {
            let n = rng.range_usize(0, 12);
            let mut ids = Vec::with_capacity(n);
            for _ in 0..n {
                let mut id = rng.video_id();
                while ids.contains(&id) {
                    id = rng.video_id();
                }
                ids.push(id);
            }
            let src_idx = if n == 0 { 0 } else { rng.range_usize(0, n) };
            let anchor_idx = if n == 0 { 0 } else { rng.range_usize(0, n) };
            let after = rng.gen_bool();
            let use_missing = rng.gen_prob(1, 5);
            let decoy_count = rng.range_usize(0, 5);
            let good_tok = rng.token_str(8, 20);
            let probe_id = match rng.range_usize(0, 6) {
                0 => format!("MPAD{}", rng.token_str(4, 12)),
                1 => format!("FEmusic_charts{}", rng.token_str(0, 8)),
                2 => format!("FEmusic_moods_and_genres{}", rng.token_str(0, 8)),
                3 => format!("FEmusic_unknown_{}", rng.token_str(2, 8)),
                4 => rng.album_browse_id(),
                _ => rng.unicode_str(18),
            };
            (ids, src_idx, anchor_idx, after, use_missing, decoy_count, good_tok, probe_id)
        },
        no_shrink,
        |(ids, src_idx, anchor_idx, after, use_missing, decoy_count, good_tok, probe_id)| {
            // 1. toggle_of skips matching icons missing default/toggled tokens
            let mut menu = Vec::new();
            for _ in 0..*decoy_count {
                menu.push(mk_toggle_item("KEEP", None, None));
                menu.push(mk_toggle_item("KEEP", Some("only_def"), None));
            }
            menu.push(mk_toggle_item("KEEP", Some(good_tok), Some("tog_tok")));
            let found = music_pb::toggle_of(&menu, &[("KEEP", false)])
                .ok_or("toggle_of stopped on decoy without tokens")?;
            prop_eq!(found.token, *good_tok);

            // 2. moved_to permutation & anchor invariants
            let tracks: Vec<Track> = ids
                .iter()
                .map(|id| Track {
                    video_id: id.clone(),
                    set_video_id: None,
                    title: id.clone(),
                    artist: "A".into(),
                    duration_sec: Some(120),
                    art_track: Some(true),
                    rank: None,
                    rank_trend: None,
                    plays: None,
                })
                .collect();
            let moving = if *use_missing || tracks.is_empty() {
                "missing0001".to_string()
            } else {
                tracks[*src_idx].video_id.clone()
            };
            let anchor = if tracks.is_empty() {
                "missing0002".to_string()
            } else {
                tracks[*anchor_idx].video_id.clone()
            };
            let target = if *after {
                MoveTarget::After { after: anchor.clone() }
            } else {
                MoveTarget::Before { before: anchor.clone() }
            };
            let moved = lib_pb::moved_to(&tracks, &moving, &target);
            // Multiset preserved
            let mut before_set: Vec<&str> = tracks.iter().map(|t| t.video_id.as_str()).collect();
            let mut after_set: Vec<&str> = moved.iter().map(|t| t.video_id.as_str()).collect();
            before_set.sort_unstable();
            after_set.sort_unstable();
            prop_eq!(before_set, after_set, "moved_to did not preserve track multiset");

            if *use_missing || tracks.is_empty() || moving == anchor {
                prop_eq!(moved, tracks);
            } else {
                let pos_m = moved.iter().position(|t| t.video_id == moving).unwrap();
                let pos_a = moved.iter().position(|t| t.video_id == anchor).unwrap();
                if *after {
                    prop_eq!(pos_m, pos_a + 1, "After target must place moved right after anchor");
                } else {
                    prop_eq!(pos_m + 1, pos_a, "Before target must place moved right before anchor");
                }
            }

            // 3. find_playlist_video_continuation ignores unrelated sidebar continuations
            let sidebar_only = json!({
                "contents": {
                    "musicCarouselShelfRenderer": {
                        "continuations": [{ "nextContinuationData": { "continuation": "SIDEBAR_BAD" } }]
                    }
                }
            });
            prop_eq!(lib_pb::find_playlist_video_continuation(&sidebar_only), None);

            // 4. is_browsable_id exact prefix spec
            let expected_browsable = probe_id.starts_with("MPAD")
                || probe_id.strip_prefix("FEmusic_").is_some_and(|r| {
                    r.starts_with("new_releases")
                        || r.starts_with("charts")
                        || r.starts_with("moods_and_genres")
                        || r.starts_with("listen_again")
                        || r.starts_with("quick_picks")
                        || r.starts_with("explore")
                });
            prop_eq!(music_pb::is_browsable_id(probe_id), expected_browsable);
            Ok(())
        },
    );

    // forget_shelves retains playlist:* and library:* while evicting shelf/home keys
    let dir = std::env::temp_dir().join(format!("melodesk-prop-b47-{}", std::process::id()));
    let svc = MusicService::new(Arc::new(InnerTube::new(
        reqwest::Client::new(),
        AccountManager::new(dir.clone()),
    )));
    music_pb::service_cache_insert(&svc, "home".into(), Arc::new(1u8));
    music_pb::service_cache_insert(&svc, "browse:FEmusic_explore:".into(), Arc::new(2u8));
    music_pb::service_cache_insert(&svc, "playlist:PL123".into(), Arc::new(3u8));
    music_pb::service_cache_insert(&svc, "library".into(), Arc::new(4u8));
    svc.forget_shelves();
    assert!(!music_pb::service_cache_contains(&svc, "home"));
    assert!(!music_pb::service_cache_contains(&svc, "browse:FEmusic_explore:"));
    assert!(music_pb::service_cache_contains(&svc, "playlist:PL123"));
    assert!(music_pb::service_cache_contains(&svc, "library"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// B43: Legacy SQLite schema migration preserves all rows, sequence, and all 5 `LyricsSource`s,
/// and reopening an already-migrated DB is idempotent.
#[test]
fn prop_b43_legacy_sqlite_migration_preserves_rows_and_idempotence() {
    forall(
        "b43_legacy_sqlite_migration",
        25,
        |rng| {
            let n = rng.range_usize(1, 6);
            let mut rows = Vec::with_capacity(n);
            for i in 0..n {
                let mut vid = rng.video_id();
                while rows.iter().any(|(v, _): &(String, String)| v == &vid) {
                    vid = rng.video_id();
                }
                rows.push((vid, format!("line_{i}_{}", rng.alnum_str(3, 8))));
            }
            rows
        },
        no_shrink,
        |rows| {
            let unique_path = std::env::temp_dir().join(format!(
                "melodesk-prop-b43-{}-{}.db",
                std::process::id(),
                rows[0].0
            ));
            let _ = std::fs::remove_file(&unique_path);
            {
                // Seed an authentic legacy v1 schema (with `lrclib_id` & `created_at`, no `synced`,
                // old source check without ytmusic/netease/qqmusic, no v4 summary columns).
                let conn = rusqlite::Connection::open(&unique_path).map_err(|e| e.to_string())?;
                conn.execute_batch(
                    "create table lyrics (
                        video_id text primary key,
                        source text not null check (source in ('manual', 'lrclib')),
                        lrclib_id integer check ((source = 'lrclib') = (lrclib_id is not null)),
                        lines text not null,
                        created_at text not null,
                        updated_at text not null
                    ) strict;
                    create table lyrics_history (
                        id integer primary key autoincrement,
                        video_id text not null,
                        source text not null check (source in ('manual', 'lrclib')),
                        lrclib_id integer check ((source = 'lrclib') = (lrclib_id is not null)),
                        lines text not null,
                        saved_at text not null
                    ) strict;",
                )
                .map_err(|e| e.to_string())?;
                for (vid, text) in rows {
                    let lines_json = serde_json::to_string(&vec![LyricLine {
                        start_ms: 1000,
                        end_ms: Some(2000),
                        text: text.clone(),
                        translation: Some("tr".into()),
                        stanza: None,
                    }])
                    .unwrap();
                    conn.execute(
                        "insert into lyrics (video_id, source, lrclib_id, lines, created_at, updated_at)
                         values (?1, 'lrclib', 42, ?2, '2025-01-01T00:00:00.000Z', '2025-01-01T00:00:00.000Z')",
                        rusqlite::params![vid, lines_json],
                    )
                    .map_err(|e| e.to_string())?;
                    conn.execute(
                        "insert into lyrics_history (video_id, source, lrclib_id, lines, saved_at)
                         values (?1, 'manual', null, ?2, '2025-01-01T00:00:00.000Z')",
                        rusqlite::params![vid, lines_json],
                    )
                    .map_err(|e| e.to_string())?;
                }
            }

            // Open with Database::open -> migrates cleanly to v4 with A6 backfill!
            let db = Database::open(&unique_path).map_err(|e| e.to_string())?;
            for (vid, text) in rows {
                let stored = lyrics_store::read_lyrics(&db, vid)
                    .map_err(|e| e.to_string())?
                    .lyrics
                    .ok_or("lost migrated lyrics row")?;
                prop_eq!(stored.lines.len(), 1);
                prop_eq!(stored.lines[0].text, *text);
                let hist =
                    lyrics_store::read_lyrics_history(&db, vid).map_err(|e| e.to_string())?;
                prop_eq!(hist.len(), 1);
                prop_eq!(hist[0].line_count, 1);
                prop_eq!(hist[0].translated_count, 1);
                prop_eq!(hist[0].preview.len(), 1);
                prop_eq!(hist[0].preview[0].text, *text);
            }
            // All 5 LyricsSource variants now accepted after migration.
            let sample_line = vec![LyricLine {
                start_ms: 0,
                end_ms: None,
                text: "ok".into(),
                translation: None,
                stanza: None,
            }];
            for src in [
                LyricsSource::Manual,
                LyricsSource::Lrclib,
                LyricsSource::Ytmusic,
                LyricsSource::Netease,
                LyricsSource::Qqmusic,
            ] {
                let lrc_id = (src == LyricsSource::Lrclib).then_some(42);
                let version = lyrics_store::current_version(&db, &rows[0].0);
                lyrics_store::save_lyrics(&db, &rows[0].0, src, lrc_id, true, sample_line.clone(), version)
                    .map_err(|e| format!("failed saving source {src:?}: {e}"))?;
            }
            drop(db);

            // Reopen is idempotent.
            let db2 = Database::open(&unique_path).map_err(|e| e.to_string())?;
            let check_row = lyrics_store::read_lyrics(&db2, &rows[0].0).map_err(|e| e.to_string())?;
            prop_check!(check_row.lyrics.is_some());
            drop(db2);
            let _ = std::fs::remove_file(&unique_path);
            let _ = std::fs::remove_file(unique_path.with_extension("db-wal"));
            let _ = std::fs::remove_file(unique_path.with_extension("db-shm"));
            Ok(())
        },
    );
}

#[allow(dead_code)]
fn _use_rng_import(_: &mut Rng) {}
