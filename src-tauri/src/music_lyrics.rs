use crate::cache::{LookupCache, LOOKUP_TTL_MS};
use crate::error::AppResult;
use crate::innertube::{browse_page_type, find_first, runs_text, runs_text_cow, ClientKind, InnerTube};
use crate::lyrics::{unsynced_lines, MAX_LYRIC_MS};
use crate::models::{LyricLine, MusicLyrics};
use serde_json::{json, Value};

const MISSING_TTL_MS: u64 = 24 * 60 * 60 * 1000;
const LYRICS_PAGE: &str = "MUSIC_PAGE_TYPE_TRACK_LYRICS";

pub async fn fetch_music_lyrics(
    yt: &InnerTube,
    cache: &LookupCache,
    video_id: &str,
) -> AppResult<Option<MusicLyrics>> {
    let key = format!("ytlyrics:2:{video_id}");
    let logged_in = yt.is_logged_in();
    cache
        .cached(
            &key,
            || async {
                let next = yt.execute_next_video(video_id).await?;
                let Some(browse_id) = lyrics_page_of(&next) else {
                    return Ok(None);
                };

                let page = yt
                    .execute(
                        ClientKind::YtMusic,
                        "/browse",
                        json!({ "browseId": browse_id }),
                    )
                    .await?;
                Ok(read_timed_lyrics_page(&page).or_else(|| read_plain_lyrics_page(&page)))
            },
            |found| {
                if found.is_some() {
                    LOOKUP_TTL_MS
                } else if logged_in {
                    MISSING_TTL_MS
                } else {
                    0
                }
            },
        )
        .await
}

fn lyrics_page_of(data: &Value) -> Option<String> {
    let tabs = data
        .get("contents")?
        .get("singleColumnMusicWatchNextResultsRenderer")?
        .get("tabbedRenderer")?
        .get("watchNextTabbedResultsRenderer")?
        .get("tabs")?
        .as_array()?;
    for entry in tabs {
        let Some(tab) = entry.get("tabRenderer") else {
            continue;
        };
        let Some(endpoint) = tab.get("endpoint").and_then(|e| e.get("browseEndpoint")) else {
            continue;
        };
        if browse_page_type(endpoint) != Some(LYRICS_PAGE) {
            continue;
        }
        if tab.get("unselectable").and_then(Value::as_bool) == Some(true) {
            return None;
        }
        return endpoint
            .get("browseId")
            .and_then(Value::as_str)
            .map(str::to_string);
    }
    None
}

fn json_i64(val: Option<&Value>) -> Option<i64> {
    let v = val?;
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn is_music_note_filler(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.is_empty()
        || trimmed
            .chars()
            .all(|c| c.is_whitespace() || matches!(c, '♪' | '♫' | '♬' | '🎵' | '🎶' | '•' | '·'))
}

fn extract_timed_credit(data: &Value) -> String {
    if let Some(val) = find_first(data, "sourceMessage") {
        if let Some(s) = val.as_str() {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        let text = runs_text(Some(val)).trim().to_string();
        if !text.is_empty() {
            return text;
        }
    }
    if let Some(val) = find_first(data, "footer") {
        let text = runs_text(Some(val)).trim().to_string();
        if !text.is_empty() {
            return text;
        }
    }
    String::new()
}

pub(crate) fn read_timed_lyrics_page(data: &Value) -> Option<MusicLyrics> {
    let items = find_first(data, "timedLyricsData")?.as_array()?;
    let mut raw_entries: Vec<(i64, Option<i64>, String)> = Vec::with_capacity(items.len());

    for item in items {
        let cue = item.get("cueRange");
        let Some(start_ms) = json_i64(cue.and_then(|c| c.get("startTimeMilliseconds"))) else {
            continue;
        };
        if start_ms < 0 {
            continue;
        }
        let start_ms = start_ms.min(MAX_LYRIC_MS);
        let end_ms = json_i64(cue.and_then(|c| c.get("endTimeMilliseconds")))
            .map(|end| end.min(MAX_LYRIC_MS))
            .filter(|&end| end > start_ms);
        let raw_text = item
            .get("lyricLine")
            .and_then(Value::as_str)
            .map(std::borrow::Cow::Borrowed)
            .unwrap_or_else(|| runs_text_cow(item.get("lyricLine")));
        raw_entries.push((start_ms, end_ms, raw_text.trim().to_string()));
    }

    raw_entries.sort_by_key(|(start, _, _)| *start);

    let mut lines: Vec<LyricLine> = Vec::with_capacity(raw_entries.len());
    for (start_ms, end_ms, text) in raw_entries {
        if is_music_note_filler(&text) {
            if let Some(prev) = lines.last_mut() {
                if prev.end_ms.is_none() && start_ms > prev.start_ms {
                    prev.end_ms = Some(start_ms);
                }
            }
            continue;
        }
        if lines.last().is_some_and(|prev| prev.start_ms == start_ms) {
            if let Some(prev) = lines.last_mut() {
                if prev.text != text {
                    prev.translation = Some(match prev.translation.take() {
                        Some(existing) => format!("{existing} / {text}"),
                        None => text,
                    });
                }
            }
        } else {
            lines.push(LyricLine {
                start_ms,
                end_ms,
                text,
                translation: None,
                stanza: None,
            });
        }
    }

    if lines.is_empty() {
        return None;
    }

    Some(MusicLyrics {
        synced: true,
        lines,
        credit: extract_timed_credit(data),
    })
}

fn read_plain_lyrics_page(data: &Value) -> Option<MusicLyrics> {
    let shelf = find_first(data, "musicDescriptionShelfRenderer")?;
    let text = runs_text(shelf.get("description"));
    if text.trim().is_empty() {
        return None;
    }
    let lines = unsynced_lines(&text);
    if lines.is_empty() {
        return None;
    }
    let credit = runs_text(shelf.get("footer")).trim().to_string();
    Some(MusicLyrics {
        synced: false,
        lines,
        credit,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_android_music_timed_lyrics_model_with_string_and_int_timestamps() {
        let payload = json!({
            "contents": {
                "elementRenderer": {
                    "newElement": {
                        "type": {
                            "componentType": {
                                "model": {
                                    "timedLyricsModel": {
                                        "lyricsData": {
                                            "timedLyricsData": [
                                                {
                                                    "lyricLine": "♪",
                                                    "cueRange": {
                                                        "startTimeMilliseconds": "0",
                                                        "endTimeMilliseconds": "12000"
                                                    }
                                                },
                                                {
                                                    "lyricLine": "First synced line",
                                                    "cueRange": {
                                                        "startTimeMilliseconds": "12500",
                                                        "endTimeMilliseconds": "16200"
                                                    }
                                                },
                                                {
                                                    "lyricLine": "Second synced line",
                                                    "cueRange": {
                                                        "startTimeMilliseconds": 22000,
                                                        "endTimeMilliseconds": 26500
                                                    }
                                                }
                                            ],
                                            "sourceMessage": "출처: Musixmatch"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        });

        let parsed = read_timed_lyrics_page(&payload).expect("timed lyrics");
        assert!(parsed.synced);
        assert_eq!(parsed.credit, "출처: Musixmatch");
        assert_eq!(parsed.lines.len(), 2);
        assert_eq!(parsed.lines[0].start_ms, 12_500);
        assert_eq!(parsed.lines[0].end_ms, Some(16_200));
        assert_eq!(parsed.lines[0].text, "First synced line");
        assert_eq!(parsed.lines[1].start_ms, 22_000);
        assert_eq!(parsed.lines[1].end_ms, Some(26_500));
        assert_eq!(parsed.lines[1].text, "Second synced line");

        // BE-05: huge timestamps are capped to MAX_LYRIC_MS so shifting never overflows.
        let huge_payload = json!({
            "timedLyricsData": [{
                "lyricLine": "Far future",
                "cueRange": {
                    "startTimeMilliseconds": i64::MAX - 10,
                    "endTimeMilliseconds": i64::MAX
                }
            }]
        });
        let capped = read_timed_lyrics_page(&huge_payload).expect("capped lyrics");
        assert_eq!(capped.lines[0].start_ms, MAX_LYRIC_MS);
        assert_eq!(capped.lines[0].end_ms, None);
    }
}
