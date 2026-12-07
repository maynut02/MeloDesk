use crate::db::Database;
use crate::error::AppResult;
use crate::lyrics::{carry_translations, try_shift_lyrics_in_place, ShiftError, PREVIEW_LINES};
use crate::models::{now_iso_string, LyricLine, LyricsHistoryEntry, LyricsSource};
use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use std::collections::HashSet;

const HISTORY_LIMIT: i64 = 100;

#[derive(Debug, Clone)]
pub struct StoredLyrics {
    pub source: LyricsSource,
    pub synced: bool,
    pub lines: Vec<LyricLine>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveTranslationsResult {
    Saved,
    Missing,
    Mismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreLyricsResult {
    Restored,
    Missing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShiftLyricsResult {
    Shifted,
    Missing,
    Unsynced,
    Early,
    Overflow,
}

fn parse_lines(json: &str) -> AppResult<Vec<LyricLine>> {
    Ok(serde_json::from_str(json)?)
}

pub(crate) fn compute_history_summary(lines: &[LyricLine]) -> AppResult<(i64, i64, String)> {
    let line_count = lines.len() as i64;
    let translated_count = lines
        .iter()
        .filter(|l| l.translation.as_deref().is_some_and(|t| !t.is_empty()))
        .count() as i64;
    let preview_json = serde_json::to_string(&lines[..lines.len().min(PREVIEW_LINES)])?;
    Ok((line_count, translated_count, preview_json))
}

fn archive_with_summary(
    tx: &rusqlite::Transaction<'_>,
    video_id: &str,
    summary: (i64, i64, String),
) -> AppResult<()> {
    let (line_count, translated_count, preview_json) = summary;
    let mut stmt = tx.prepare_cached(
        "insert into lyrics_history
            (video_id, source, lrclib_id, synced, lines, saved_at, line_count, translated_count, preview_json)
         select video_id, source, lrclib_id, synced, lines, updated_at, ?2, ?3, ?4
         from lyrics where video_id = ?1",
    )?;
    stmt.execute(params![video_id, line_count, translated_count, preview_json])?;
    Ok(())
}

fn archive_current(tx: &rusqlite::Transaction<'_>, video_id: &str) -> AppResult<()> {
    let existing: Option<String> = {
        let mut stmt = tx.prepare_cached("select lines from lyrics where video_id = ?1")?;
        stmt.query_row(params![video_id], |r| r.get(0)).optional()?
    };
    let Some(lines_json) = existing else {
        return Ok(());
    };
    let lines = parse_lines(&lines_json)?;
    archive_with_summary(tx, video_id, compute_history_summary(&lines)?)
}

fn put_lyrics(
    tx: &rusqlite::Transaction<'_>,
    video_id: &str,
    source: LyricsSource,
    lrclib_id: Option<i64>,
    synced: i64,
    lines_json: &str,
) -> AppResult<()> {
    let now = now_iso_string();
    let mut stmt = tx.prepare_cached(
        "insert into lyrics (video_id, source, lrclib_id, synced, lines, created_at, updated_at)
         values (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         on conflict (video_id) do update
           set source = excluded.source,
               lrclib_id = excluded.lrclib_id,
               synced = excluded.synced,
               lines = excluded.lines,
               updated_at = excluded.updated_at",
    )?;
    stmt.execute(params![
        video_id,
        source.as_str(),
        lrclib_id,
        synced,
        lines_json,
        now,
        now
    ])?;
    Ok(())
}

pub fn read_lyrics(db: &Database, video_id: &str) -> AppResult<Option<StoredLyrics>> {
    let row: Option<(String, i64, String)> = db.with_conn(|conn| {
        let mut stmt =
            conn.prepare_cached("select source, synced, lines from lyrics where video_id = ?1")?;
        let row = stmt
            .query_row(params![video_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        Ok(row)
    })?;

    match row {
        Some((source_str, synced, lines_json)) => {
            let source = LyricsSource::from_db(&source_str).unwrap_or(LyricsSource::Manual);
            Ok(Some(StoredLyrics {
                source,
                synced: synced == 1,
                lines: parse_lines(&lines_json)?,
            }))
        }
        None => Ok(None),
    }
}

pub fn find_videos_with_lyrics<S: AsRef<str> + Serialize>(
    db: &Database,
    video_ids: &[S],
) -> AppResult<HashSet<String>> {
    if video_ids.is_empty() {
        return Ok(HashSet::new());
    }
    let json = serde_json::to_string(video_ids)?;
    db.with_conn(|conn| {
        let mut stmt = conn.prepare_cached(
            "select video_id from lyrics where video_id in (select value from json_each(?1))",
        )?;
        let mut rows = stmt.query(params![json])?;
        let mut set = HashSet::new();
        while let Some(row) = rows.next()? {
            set.insert(row.get::<_, String>(0)?);
        }
        Ok(set)
    })
}

pub fn list_videos_with_lyrics(db: &Database, limit: usize) -> AppResult<Vec<String>> {
    db.with_conn(|conn| {
        let mut stmt = conn.prepare_cached(
            "select video_id from lyrics order by updated_at desc, video_id limit ?1",
        )?;
        let mut rows = stmt.query(params![limit.min(i64::MAX as usize) as i64])?;
        let mut ids = Vec::with_capacity(limit.min(200));
        while let Some(row) = rows.next()? {
            ids.push(row.get::<_, String>(0)?);
        }
        Ok(ids)
    })
}

pub fn save_lyrics(
    db: &Database,
    video_id: &str,
    source: LyricsSource,
    lrclib_id: Option<i64>,
    synced: bool,
    lines: Vec<LyricLine>,
) -> AppResult<usize> {
    let synced_int = if synced { 1i64 } else { 0i64 };
    db.with_tx(|tx| {
        let current: Option<(String, Option<i64>, i64, String)> = {
            let mut stmt = tx.prepare_cached(
                "select source, lrclib_id, synced, lines from lyrics where video_id = ?1",
            )?;
            stmt.query_row(params![video_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()?
        };

        let Some((cur_source, cur_lrclib_id, cur_synced, cur_lines_json)) = current else {
            let json = serde_json::to_string(&lines)?;
            put_lyrics(tx, video_id, source, lrclib_id, synced_int, &json)?;
            return Ok(0);
        };

        let before = parse_lines(&cur_lines_json)?;
        let (carried_lines, carried) = carry_translations(&before, lines);
        let same = cur_source == source.as_str()
            && cur_lrclib_id == lrclib_id
            && cur_synced == synced_int
            && before == carried_lines;
        if same {
            return Ok(0);
        }
        archive_with_summary(tx, video_id, compute_history_summary(&before)?)?;
        let json = serde_json::to_string(&carried_lines)?;
        put_lyrics(tx, video_id, source, lrclib_id, synced_int, &json)?;
        Ok(carried)
    })
}

#[cfg(test)]
pub fn save_translations<S: AsRef<str>>(
    db: &Database,
    video_id: &str,
    translations: &[S],
) -> AppResult<SaveTranslationsResult> {
    save_translations_or_seed(db, video_id, translations, None)
}

pub fn save_translations_or_seed<S: AsRef<str>>(
    db: &Database,
    video_id: &str,
    translations: &[S],
    seed: Option<(LyricsSource, bool, Vec<LyricLine>)>,
) -> AppResult<SaveTranslationsResult> {
    db.with_tx(|tx| {
        let row: Option<String> = {
            let mut stmt = tx.prepare_cached("select lines from lyrics where video_id = ?1")?;
            stmt.query_row(params![video_id], |r| r.get(0)).optional()?
        };
        let Some(lines_json) = row else {
            let Some((source, synced, mut lines)) = seed else {
                return Ok(SaveTranslationsResult::Missing);
            };
            if lines.is_empty() || lines.len() != translations.len() {
                return Ok(SaveTranslationsResult::Mismatch);
            }
            for (line, raw) in lines.iter_mut().zip(translations.iter()) {
                let trimmed = raw.as_ref().trim();
                line.translation = (!trimmed.is_empty()).then(|| trimmed.to_string());
            }
            let synced_int = if synced { 1i64 } else { 0i64 };
            let json = serde_json::to_string(&lines)?;
            put_lyrics(tx, video_id, source, None, synced_int, &json)?;
            return Ok(SaveTranslationsResult::Saved);
        };
        let mut current = parse_lines(&lines_json)?;
        if current.len() != translations.len() {
            return Ok(SaveTranslationsResult::Mismatch);
        }

        let orig_summary = compute_history_summary(&current)?;
        let mut changed = false;
        for (line, raw) in current.iter_mut().zip(translations.iter()) {
            let trimmed = raw.as_ref().trim();
            let next_opt = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            };
            if line.translation.as_deref() != next_opt {
                line.translation = next_opt.map(str::to_string);
                changed = true;
            }
        }

        if !changed {
            return Ok(SaveTranslationsResult::Saved);
        }

        archive_with_summary(tx, video_id, orig_summary)?;
        let json = serde_json::to_string(&current)?;
        let mut stmt =
            tx.prepare_cached("update lyrics set lines = ?1, updated_at = ?2 where video_id = ?3")?;
        stmt.execute(params![json, now_iso_string(), video_id])?;
        Ok(SaveTranslationsResult::Saved)
    })
}

pub fn read_lyrics_history(db: &Database, video_id: &str) -> AppResult<Vec<LyricsHistoryEntry>> {
    type RawRow = (
        i64,
        String,
        i64,
        String,
        Option<i64>,
        Option<i64>,
        Option<String>,
        Option<String>,
    );
    let raw_rows: Vec<RawRow> = db.with_conn(|conn| {
        let mut stmt = conn.prepare_cached(
            "select id, source, synced, saved_at, line_count, translated_count, preview_json,
                    case when preview_json is null then lines else null end
             from lyrics_history
             where video_id = ?1 order by id desc limit ?2",
        )?;
        let mut rows = stmt.query(params![video_id, HISTORY_LIMIT])?;
        let mut collected = Vec::new();
        while let Some(row) = rows.next()? {
            collected.push((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
            ));
        }
        Ok(collected)
    })?;

    let mut out = Vec::with_capacity(raw_rows.len());
    for (
        id,
        source_str,
        synced,
        saved_at,
        line_count,
        translated_count,
        preview_json,
        fallback_lines,
    ) in raw_rows
    {
        let (line_count, translated_count, preview) =
            if let (Some(lc), Some(tc), Some(pj)) = (line_count, translated_count, preview_json) {
                (
                    usize::try_from(lc).unwrap_or(0),
                    usize::try_from(tc).unwrap_or(0),
                    parse_lines(&pj)?,
                )
            } else {
                let lines = parse_lines(fallback_lines.as_deref().unwrap_or("[]"))?;
                let lc = lines.len();
                let tc = lines
                    .iter()
                    .filter(|l| l.translation.as_deref().is_some_and(|t| !t.is_empty()))
                    .count();
                let preview = lines.into_iter().take(PREVIEW_LINES).collect();
                (lc, tc, preview)
            };
        out.push(LyricsHistoryEntry {
            id,
            source: LyricsSource::from_db(&source_str).unwrap_or(LyricsSource::Manual),
            saved_at,
            synced: synced == 1,
            line_count,
            translated_count,
            preview,
        });
    }
    Ok(out)
}

pub fn restore_lyrics(
    db: &Database,
    video_id: &str,
    history_id: i64,
) -> AppResult<RestoreLyricsResult> {
    db.with_tx(|tx| {
        let entry: Option<(String, Option<i64>, i64, String)> = {
            let mut stmt = tx.prepare_cached(
                "select source, lrclib_id, synced, lines from lyrics_history where id = ?1 and video_id = ?2",
            )?;
            stmt.query_row(params![history_id, video_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()?
        };
        let Some((source_str, lrclib_id, synced, lines_json)) = entry else {
            return Ok(RestoreLyricsResult::Missing);
        };
        archive_current(tx, video_id)?;
        let source = LyricsSource::from_db(&source_str).unwrap_or(LyricsSource::Manual);
        put_lyrics(tx, video_id, source, lrclib_id, synced, &lines_json)?;
        let mut del = tx.prepare_cached("delete from lyrics_history where id = ?1")?;
        del.execute(params![history_id])?;
        Ok(RestoreLyricsResult::Restored)
    })
}

pub fn delete_lyrics(db: &Database, video_id: &str) -> AppResult<bool> {
    db.with_tx(|tx| {
        archive_current(tx, video_id)?;
        let mut del = tx.prepare_cached("delete from lyrics where video_id = ?1")?;
        let changes = del.execute(params![video_id])?;
        Ok(changes > 0)
    })
}

pub fn shift_saved_lyrics(
    db: &Database,
    video_id: &str,
    delta_ms: i64,
) -> AppResult<ShiftLyricsResult> {
    db.with_tx(|tx| {
        let row: Option<(i64, String)> = {
            let mut stmt =
                tx.prepare_cached("select synced, lines from lyrics where video_id = ?1")?;
            stmt.query_row(params![video_id], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?
        };
        let Some((synced, lines_json)) = row else {
            return Ok(ShiftLyricsResult::Missing);
        };
        if synced != 1 {
            return Ok(ShiftLyricsResult::Unsynced);
        }
        let mut current = parse_lines(&lines_json)?;
        let orig_summary = compute_history_summary(&current)?;
        match try_shift_lyrics_in_place(&mut current, delta_ms) {
            Ok(()) => {}
            Err(ShiftError::Early | ShiftError::Empty) => return Ok(ShiftLyricsResult::Early),
            Err(ShiftError::Overflow) => return Ok(ShiftLyricsResult::Overflow),
        }
        if delta_ms == 0 {
            return Ok(ShiftLyricsResult::Shifted);
        }
        archive_with_summary(tx, video_id, orig_summary)?;
        let json = serde_json::to_string(&current)?;
        let mut stmt =
            tx.prepare_cached("update lyrics set lines = ?1, updated_at = ?2 where video_id = ?3")?;
        stmt.execute(params![json, now_iso_string(), video_id])?;
        Ok(ShiftLyricsResult::Shifted)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_lyrics_lifecycle_with_history_restore_and_shift() {
        let db = Database::open_in_memory().unwrap();
        let vid = "dQw4w9WgXcQ";
        let line1 = vec![LyricLine {
            start_ms: 1000,
            end_ms: None,
            text: "Never gonna give you up".into(),
            translation: None,
            stanza: None,
        }];
        assert_eq!(save_lyrics(&db, vid, LyricsSource::Manual, None, true, line1).unwrap(), 0);
        assert_eq!(
            save_translations(&db, vid, &["절대 포기하지 않아"]).unwrap(),
            SaveTranslationsResult::Saved
        );
        // Unchanged translations must not create a redundant history archive.
        assert_eq!(
            save_translations(&db, vid, &["절대 포기하지 않아"]).unwrap(),
            SaveTranslationsResult::Saved
        );
        assert_eq!(read_lyrics_history(&db, vid).unwrap().len(), 1);
        // Save new lyrics with same text -> translation carried over!
        let line2 = vec![LyricLine {
            start_ms: 1200,
            end_ms: Some(3000),
            text: "never gonna give you up!".into(),
            translation: None,
            stanza: None,
        }];
        let carried = save_lyrics(&db, vid, LyricsSource::Lrclib, Some(42), true, line2).unwrap();
        assert_eq!(carried, 1);

        // Shift forward by 500ms
        assert_eq!(shift_saved_lyrics(&db, vid, 500).unwrap(), ShiftLyricsResult::Shifted);
        let cur = read_lyrics(&db, vid).unwrap().unwrap();
        assert_eq!(cur.lines[0].start_ms, 1700);
        assert_eq!(cur.lines[0].translation.as_deref(), Some("절대 포기하지 않아"));

        let hist = read_lyrics_history(&db, vid).unwrap();
        assert_eq!(hist.len(), 3);

        // Restore oldest entry
        assert_eq!(
            restore_lyrics(&db, vid, hist.last().unwrap().id).unwrap(),
            RestoreLyricsResult::Restored
        );
        let restored = read_lyrics(&db, vid).unwrap().unwrap();
        assert_eq!(restored.lines[0].start_ms, 1000);
        assert_eq!(restored.lines[0].translation, None);

        // Delete archives current
        assert!(delete_lyrics(&db, vid).unwrap());
        assert!(read_lyrics(&db, vid).unwrap().is_none());
        assert!(!delete_lyrics(&db, vid).unwrap());

        // BE-05: positive overflow returns Overflow (not Early).
        let huge = vec![LyricLine {
            start_ms: i64::MAX - 100,
            end_ms: None,
            text: "Huge".into(),
            translation: None,
            stanza: None,
        }];
        save_lyrics(&db, vid, LyricsSource::Manual, None, true, huge).unwrap();
        assert_eq!(
            shift_saved_lyrics(&db, vid, 500).unwrap(),
            ShiftLyricsResult::Overflow
        );
    }

    #[test]
    fn save_translations_or_seed_persists_default_ytmusic_lyrics_atomically() {
        let db = Database::open_in_memory().unwrap();
        let vid = "abcdefghijk";
        let seed_lines = vec![
            LyricLine {
                start_ms: 1000,
                end_ms: Some(3500),
                text: "Hello darkness".into(),
                translation: None,
                stanza: None,
            },
            LyricLine {
                start_ms: 4000,
                end_ms: None,
                text: "My old friend".into(),
                translation: None,
                stanza: None,
            },
        ];

        // Length mismatch rejects cleanly without creating partial row
        assert_eq!(
            save_translations_or_seed(
                &db,
                vid,
                &["안녕 어둠아"],
                Some((LyricsSource::Ytmusic, true, seed_lines.clone())),
            )
            .unwrap(),
            SaveTranslationsResult::Mismatch
        );
        assert!(read_lyrics(&db, vid).unwrap().is_none());

        // Matching length seeds default lyrics + translations in one transaction
        assert_eq!(
            save_translations_or_seed(
                &db,
                vid,
                &["안녕 어둠아", "내 오랜 친구야"],
                Some((LyricsSource::Ytmusic, true, seed_lines.clone())),
            )
            .unwrap(),
            SaveTranslationsResult::Saved
        );
        let stored = read_lyrics(&db, vid).unwrap().unwrap();
        assert_eq!(stored.source, LyricsSource::Ytmusic);
        assert!(stored.synced);
        assert_eq!(stored.lines.len(), 2);
        assert_eq!(stored.lines[0].translation.as_deref(), Some("안녕 어둠아"));
        assert_eq!(stored.lines[1].translation.as_deref(), Some("내 오랜 친구야"));

        // Subsequent update archives previous version even if seed is also passed
        assert_eq!(
            save_translations_or_seed(
                &db,
                vid,
                &["안녕 어둠이여", "내 오랜 친구야"],
                Some((LyricsSource::Ytmusic, true, seed_lines)),
            )
            .unwrap(),
            SaveTranslationsResult::Saved
        );
        assert_eq!(read_lyrics_history(&db, vid).unwrap().len(), 1);
    }
}
