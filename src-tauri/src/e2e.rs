//! Local service responses for the opt-in WebView playback test. No production build includes this module.
use crate::error::{AppError, AppResult};
use crate::models::Song;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};

pub fn enabled() -> bool {
    std::env::var("MELODESK_E2E").as_deref() == Ok("1")
}

// Only the automated test supplies a backup. Interactive previews use the native dialog.
pub fn backup_fixture() -> Option<std::path::PathBuf> {
    if !enabled() || std::env::var("MELODESK_E2E_BACKUP").as_deref() != Ok("1") {
        return None;
    }
    Some(std::path::PathBuf::from(std::env::var_os("APPDATA")?).join("sample.json"))
}

const TITLES: [&str; 8] = [
    "파란 시간",
    "한밤의 산책",
    "여름 편지",
    "여백",
    "먼 바다",
    "물결",
    "잔상",
    "숲의 노래",
];
const ARTISTS: [&str; 4] = ["오후 네 시", "물빛", "스튜디오 온", "새벽 공원"];
const PAGE_SIZE: usize = 64;
const TOTAL: usize = 2_123;

fn track(n: usize) -> (String, String, String) {
    let title = if n < TITLES.len() {
        TITLES[n].to_owned()
    } else {
        format!("트랙 {:04}", n + 1)
    };
    (
        format!("MDE{:08}", n),
        title,
        ARTISTS[n % ARTISTS.len()].to_owned(),
    )
}

pub fn song(id: &Value) -> Option<Song> {
    let n = id.as_str()?.strip_prefix("MDE")?.parse::<usize>().ok()?;
    let (video_id, title, artist) = track(n);
    Some(Song {
        video_id,
        title,
        artists: vec![artist.clone()],
        artist,
        art_track: Some(true),
        lines: vec![],
        lyrics_synced: false,
        info: None,
        lyrics_source: None,
        music_lyrics: None,
    })
}

pub fn response(endpoint: &str, payload: &Value) -> AppResult<Vec<u8>> {
    static FAILED_ONCE: AtomicBool = AtomicBool::new(false);
    if endpoint != "/browse" {
        return Ok(b"{}".to_vec());
    }
    let page = if matches!(payload["browseId"].as_str(), Some("VLPLMeloDeskE2E" | "VLPLMeloDeskResume")) {
        0
    } else if let Some(n) = payload["continuation"]
        .as_str()
        .and_then(|s| s.strip_prefix("batch"))
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|n| *n <= TOTAL / PAGE_SIZE)
    {
        n
    } else {
        return Ok(b"{}".to_vec());
    };
    // Fail the first scroll once, then serve the same page on retry.
    if page == 1 && !FAILED_ONCE.swap(true, Ordering::Relaxed) {
        return Err(AppError::user("테스트 연결 오류"));
    }
    let start = page * PAGE_SIZE;
    let end = (start + PAGE_SIZE).min(TOTAL);
    let mut items: Vec<Value> = (start..end)
        .map(|n| {
            // Two distinct playlist entries can have the same video ID.
            let (id, title, artist) = track(if n == 65 { 4 } else { n });
            let column = |text: String| {
                json!({"musicResponsiveListItemFlexColumnRenderer": {
                    "text": {"runs": [{"text": text}]}
                }})
            };
            json!({"musicResponsiveListItemRenderer": {
                "playlistItemData": {"videoId": id, "playlistSetVideoId": format!("row{n}")},
                "flexColumns": [column(title), column(artist)],
                "fixedColumns": [{"musicResponsiveListItemFixedColumnRenderer": {
                    "text": {"runs": [{"text":"0:12"}]}
                }}]
            }})
        })
        .collect();
    if end < TOTAL {
        items.push(
            json!({"continuationItemRenderer": {"continuationEndpoint": {
                "continuationCommand": {"token":format!("batch{}", page + 1)}
            }}}),
        );
    }
    let body = if page == 0 {
        json!({"contents":{"sectionListRenderer":{"contents":[
            {"musicResponsiveHeaderRenderer":{
                "title":{"runs":[{"text":"나의 음악 모음"}]},
                "subtitle":{"runs":[{"text":"플레이리스트 · 테스트 데이터"}]}
            }},
            {"musicPlaylistShelfRenderer":{"contents":items}}
        ]}}})
    } else {
        json!({"onResponseReceivedActions":[{"appendContinuationItemsAction":{"continuationItems":items}}]})
    };
    Ok(serde_json::to_vec(&body)?)
}
