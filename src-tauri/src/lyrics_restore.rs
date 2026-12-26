use crate::db::Database;
use crate::error::{AppError, AppResult};
use crate::lyrics::MAX_SAFE_LYRIC_MS;
use crate::lyrics_store::{archive_current, lyrics_version};
use crate::models::{is_video_id, LyricLine, Lyrics, LyricsSource};
use rusqlite::{params, Connection, OptionalExtension};
use serde::de::{self, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const INVALID: &str = "올바른 MeloDesk 가사 백업이 아닙니다.";
const CHANGED: &str = "가사가 변경되었습니다. 백업을 다시 열어 주세요.";
const STORAGE: &str = "백업을 임시로 저장할 수 없습니다. 디스크 여유 공간을 확인해 주세요.";
pub(crate) const TOO_LARGE: &str = "가사 백업이 너무 큽니다.";

// The UI needs every conflict and all restored IDs. Keep the 100-character
// snippets alone below 40 MiB even at four bytes per character; don't cap the
// total bytes of a library or its legacy edit history.
pub(crate) const MAX_SONGS: usize = 100_000;
// Allow 1M expanded characters plus 5,000 translations of 1,000 characters even
// at six JSON bytes per character. Timed YouTube lyrics bypass the LRC line cap:
// even the smallest cue with a lyric takes > 52 bytes of an 8 MiB response.
pub(crate) const MAX_RECORD_BYTES: usize = 40 * 1024 * 1024;
pub(crate) const MAX_LINES: usize = 160_000;

// Serde's reader can grow its scratch buffer for a single string/key (or the nesting
// stack of a skipped value) before any visitor runs. Bound bytes *before* handing
// them to serde. Reset at root fields and between top-level array elements only.
// Serde still checks all JSON syntax, including skipped fields and trailing data.
struct RecordReader<R> {
    input: R,
    bounds: RecordBounds,
}

impl<R: Read> Read for RecordReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.input.read(buf)?;
        self.bounds.check(&buf[..n])?;
        Ok(n)
    }
}

struct RecordBounds {
    limit: usize,
    bytes: usize,
    depth: usize,
    quoted: bool,
    escaped: bool,
}

impl RecordBounds {
    fn new(limit: usize, depth: usize) -> Self {
        Self { limit, depth, bytes: 0, quoted: false, escaped: false }
    }

    fn check(&mut self, buf: &[u8]) -> io::Result<()> {
        for &byte in buf {
            if self.quoted {
                if self.escaped {
                    self.escaped = false;
                } else if byte == b'\\' {
                    self.escaped = true;
                } else if byte == b'"' {
                    self.quoted = false;
                }
            } else {
                match byte {
                    b'"' => self.quoted = true,
                    b'[' | b'{' => {
                        self.depth += 1;
                        if self.depth <= 2 {
                            self.bytes = 0;
                            continue;
                        }
                    }
                    b']' | b'}' => {
                        self.depth = self.depth.saturating_sub(1);
                        if self.depth < 2 {
                            self.bytes = 0;
                            continue;
                        }
                    }
                    b',' if self.depth <= 2 => {
                        self.bytes = 0;
                        continue;
                    }
                    b' ' | b'\n' | b'\r' | b'\t' => continue,
                    _ => {}
                }
            }
            self.bytes += 1;
            if self.bytes > self.limit || self.depth > 128 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, TOO_LARGE));
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct Backup {
    format: String,
    version: u32,
    #[serde(deserialize_with = "read_songs")]
    lyrics: Connection,
}

// No serde(flatten): it would buffer unknown values and the full lines array
// as generic serde content before applying the typed line limit.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    video_id: String,
    source: LyricsSource,
    lrclib_id: Option<i64>,
    synced: bool,
    #[serde(deserialize_with = "read_lines")]
    lines: Vec<LyricLine>,
    created_at: String,
    updated_at: String,
}

fn read_lines<'de, D: Deserializer<'de>>(de: D) -> Result<Vec<LyricLine>, D::Error> {
    struct Lines;
    impl<'de> Visitor<'de> for Lines {
        type Value = Vec<LyricLine>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("lyric lines")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut lines = Vec::new();
            while let Some(line) = seq.next_element()? {
                if lines.len() == MAX_LINES {
                    return Err(de::Error::custom(TOO_LARGE));
                }
                lines.push(line);
            }
            Ok(lines)
        }
    }
    de.deserialize_seq(Lines)
}

fn read_songs<'de, D: Deserializer<'de>>(de: D) -> Result<Connection, D::Error> {
    struct Songs;
    impl<'de> Visitor<'de> for Songs {
        type Value = Connection;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("current lyrics")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Connection, A::Error> {
            // An empty filename creates a private, automatically deleted SQLite
            // database that spills to disk, independent of the app's connection.
            let storage_error = |_: rusqlite::Error| <A::Error as de::Error>::custom(STORAGE);
            let mut snapshot = Connection::open("").map_err(storage_error)?;
            let tx = snapshot.transaction().map_err(storage_error)?;
            tx.execute_batch(
                "create table songs (video_id text primary key, source, lrclib_id,
                    synced, lines, created_at, updated_at)",
            )
            .map_err(storage_error)?;
            let mut insert = tx
                .prepare(
                    "insert into songs values (?1,?2,?3,?4,?5,?6,?7)
                     on conflict(video_id) do nothing",
                )
                .map_err(storage_error)?;
            let mut count = 0;
            while let Some(entry) = seq.next_element::<Entry>()? {
                if count == MAX_SONGS {
                    return Err(de::Error::custom(TOO_LARGE));
                }
                if !entry.valid() {
                    return Err(de::Error::custom(INVALID));
                }
                let lines = serde_json::to_string(&entry.lines).map_err(de::Error::custom)?;
                drop(entry.lines);
                // The primary key rejects duplicate IDs, including unchanged songs.
                let inserted = insert
                    .execute(params![
                        entry.video_id,
                        entry.source.as_str(),
                        entry.lrclib_id,
                        entry.synced,
                        lines,
                        entry.created_at,
                        entry.updated_at,
                    ])
                    .map_err(storage_error)?;
                if inserted == 0 {
                    return Err(de::Error::custom(INVALID));
                }
                insert.clear_bindings();
                count += 1;
            }
            drop(insert);
            tx.commit().map_err(storage_error)?;
            Ok(snapshot)
        }
    }
    de.deserialize_seq(Songs)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    token: String,
    new_songs: usize,
    duplicates: Vec<Duplicate>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Duplicate {
    video_id: String,
    first_line: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Restored {
    video_ids: Vec<String>,
}

#[derive(Serialize)]
pub struct Comparison {
    current: Lyrics,
    backup: Lyrics,
}

// Keep the validated snapshot here. Send full lines only for the song being compared.
pub(crate) type Pending = Arc<Mutex<Option<Prepared>>>;
pub(crate) struct Prepared {
    token: String,
    snapshot: Connection,
    // Backup order, with the revision seen at preview (also for missing songs).
    candidates: Vec<(String, i64)>,
    existing: HashMap<String, i64>,
}

impl Entry {
    fn valid(&self) -> bool {
        is_video_id(&self.video_id)
            && valid_date(&self.created_at)
            && valid_date(&self.updated_at)
            && (self.source == LyricsSource::Lrclib) == self.lrclib_id.is_some()
            && self.lrclib_id.is_none_or(|n| n > 0)
            && !self.lines.is_empty()
            && self.lines.iter().all(|line| {
                line.start_ms >= 0
                    && line.start_ms <= MAX_SAFE_LYRIC_MS
                    && line
                        .end_ms
                        .is_none_or(|end| end >= line.start_ms && end <= MAX_SAFE_LYRIC_MS)
                    && !line.text.contains('\0')
            })
            && (!self.synced
                || self
                    .lines
                    .windows(2)
                    .all(|pair| pair[0].start_ms <= pair[1].start_ms))
    }
}

fn valid_date(s: &str) -> bool {
    let Ok(ms) = s.get(20..23).unwrap_or("").parse::<i64>() else {
        return false;
    };
    if s.len() != 24 || !s.is_ascii() {
        return false;
    }
    let mut values = s[..19]
        .split(['-', 'T', ':'])
        .map(|v| v.parse::<u32>().unwrap_or(u32::MAX));
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        values.next(),
        values.next(),
        values.next(),
        values.next(),
        values.next(),
        values.next(),
    ) else {
        return false;
    };
    let days = match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => 0,
    };
    (1..=days).contains(&day)
        && hour < 24
        && minute < 60
        && second < 60
        && ms >= 0
        && s == format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{ms:03}Z")
}

// Export uses the exact JSON being written. The root object and lyrics array
// already account for two levels, including when serde skips unknown fields.
pub(crate) fn valid_backup_record(record: &str) -> bool {
    RecordBounds::new(MAX_RECORD_BYTES, 2).check(record.as_bytes()).is_ok()
        && serde_json::from_str::<Entry>(record).is_ok_and(|entry| entry.valid())
}

fn read_backup(input: impl Read, limit: usize) -> AppResult<Connection> {
    let reader = RecordReader {
        input,
        bounds: RecordBounds::new(limit, 0),
    };
    let backup: Backup = serde_json::from_reader(BufReader::new(reader)).map_err(|err| {
        if err.io_error_kind() == Some(io::ErrorKind::InvalidData) {
            return AppError::user(TOO_LARGE);
        }
        // Serde custom errors include a line/column suffix. Only pass our own
        // fixed messages to the UI, never a parser error containing file data.
        if err.is_data() {
            let message = err.to_string();
            for safe in [TOO_LARGE, STORAGE] {
                if message.starts_with(safe) {
                    return AppError::user(safe);
                }
            }
        }
        AppError::user(INVALID)
    })?;
    if backup.format != "MeloDesk.lyrics" || backup.version != 1 {
        return Err(AppError::user(INVALID));
    }
    Ok(backup.lyrics)
}

impl Prepared {
    fn snapshot_lyrics(&self, video_id: &str) -> AppResult<Lyrics> {
        let (synced, lines): (bool, String) = self
            .snapshot
            .prepare_cached("select synced, lines from songs where video_id=?1")?
            .query_row([video_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(Lyrics {
            synced,
            lines: serde_json::from_str(&lines)?,
        })
    }

    // Only the lyrics themselves matter. Source IDs and save dates can differ across devices.
    fn summarize(&mut self, conn: &Connection) -> AppResult<Preview> {
        let mut stmt = conn.prepare(
            "select version, synced, lines from lyrics_versions
             left join lyrics using(video_id) where video_id=?1",
        )?;
        let mut songs = self
            .snapshot
            .prepare("select video_id from songs order by rowid")?;
        let mut songs = songs.query([])?;
        let mut duplicates = Vec::new();
        let mut empty = true;
        while let Some(song) = songs.next()? {
            empty = false;
            let video_id: String = song.get(0)?;
            let mut rows = stmt.query([&video_id])?;
            let Some(local) = rows.next()? else {
                self.candidates.push((video_id, 0));
                continue;
            };
            let version = local.get(0)?;
            if let Some(synced) = local.get::<_, Option<bool>>(1)? {
                let backup = self.snapshot_lyrics(&video_id)?;
                if synced == backup.synced {
                    let current: Vec<LyricLine> =
                        serde_json::from_str(&local.get::<_, String>(2)?)?;
                    if current == backup.lines {
                        continue;
                    }
                }
                self.existing.insert(video_id.clone(), version);
                duplicates.push(Duplicate {
                    video_id: video_id.clone(),
                    first_line: backup
                        .lines
                        .iter()
                        .map(|line| line.text.trim())
                        .find(|text| !text.is_empty())
                        .unwrap_or_default()
                        .chars()
                        .take(100)
                        .collect(),
                });
            }
            self.candidates.push((video_id, version));
        }
        if empty {
            return Err(AppError::user("복원할 가사가 없습니다."));
        }
        Ok(Preview {
            token: self.token.clone(),
            new_songs: self.candidates.len() - duplicates.len(),
            duplicates,
        })
    }
}

pub(crate) fn preview(db: &Database, pending: &Pending, path: PathBuf) -> AppResult<Preview> {
    let file = File::open(path).map_err(|_| AppError::user("백업을 열 수 없습니다."))?;
    let mut plan = Prepared {
        token: format!("{:032x}", rand::random::<u128>()),
        snapshot: read_backup(file, MAX_RECORD_BYTES)?,
        candidates: Vec::new(),
        existing: HashMap::new(),
    };
    let summary = db.with_conn(|conn| plan.summarize(conn))?;
    *pending.lock().unwrap_or_else(|e| e.into_inner()) = Some(plan);
    Ok(summary)
}

pub(crate) fn compare(
    db: &Database,
    pending: &Pending,
    token: &str,
    video_id: &str,
) -> AppResult<Comparison> {
    let (backup, expected) = {
        let guard = pending.lock().unwrap_or_else(|e| e.into_inner());
        let plan = guard
            .as_ref()
            .filter(|p| p.token == token)
            .ok_or_else(|| AppError::user("백업을 다시 열어 주세요."))?;
        let expected = plan
            .existing
            .get(video_id)
            .ok_or_else(|| AppError::user(CHANGED))?;
        (plan.snapshot_lyrics(video_id)?, *expected)
    };
    let (synced, lines): (bool, String) = db.with_conn(|conn| {
        conn.query_row(
            "select synced, lines from lyrics join lyrics_versions using(video_id)
             where video_id=?1 and version=?2",
            params![video_id, expected],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| AppError::user(CHANGED))
    })?;
    Ok(Comparison {
        current: Lyrics {
            synced,
            lines: serde_json::from_str(&lines)?,
        },
        backup,
    })
}

pub(crate) fn take(pending: &Pending, token: &str) -> AppResult<Prepared> {
    pending
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take_if(|p| p.token == token)
        .ok_or_else(|| AppError::user("백업을 다시 열어 주세요."))
}

impl Prepared {
    pub(crate) fn apply(
        self,
        db: &Database,
        overwrite_ids: HashSet<String>,
    ) -> AppResult<Restored> {
        if !overwrite_ids
            .iter()
            .all(|id| self.existing.contains_key(id))
        {
            return Err(AppError::user("중복 곡만 선택해 주세요."));
        }
        db.with_tx(|tx| {
            let mut result = Restored {
                video_ids: Vec::new(),
            };
            let mut insert = tx.prepare(
                "insert into lyrics (video_id,source,lrclib_id,synced,lines,created_at,updated_at)
                 values (?1,?2,?3,?4,?5,?6,?7) on conflict(video_id) do update set
                 source=excluded.source,lrclib_id=excluded.lrclib_id,synced=excluded.synced,
                 lines=excluded.lines,updated_at=excluded.updated_at",
            )?;
            let mut snapshot = self.snapshot.prepare(
                "select source, lrclib_id, synced, lines, created_at, updated_at
                 from songs where video_id=?1",
            )?;
            for (video_id, expected) in self.candidates {
                if lyrics_version(tx, &video_id)? != expected {
                    return Err(AppError::user(CHANGED));
                }
                if self.existing.contains_key(&video_id) {
                    if !overwrite_ids.contains(&video_id) {
                        continue;
                    }
                    archive_current(tx, &video_id)?;
                }
                snapshot.query_row([&video_id], |row| {
                    insert.execute(params![
                        video_id,
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<i64>>(1)?,
                        row.get::<_, bool>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                    ])
                })?;
                result.video_ids.push(video_id);
            }
            Ok(result)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lyrics::read_lyrics_text;
    use crate::lyrics_export::{write_file, Export};
    use crate::lyrics_store::{
        current_version, delete_lyrics, read_lyrics, read_lyrics_history, save_lyrics,
    };
    const A: &str = "MDE00000001";
    const B: &str = "MDE00000002";

    fn put(db: &Database, id: &str, text: &str) {
        let parsed = read_lyrics_text(text, text);
        save_lyrics(
            db,
            id,
            LyricsSource::Manual,
            None,
            parsed.synced,
            parsed.lines,
            current_version(db, id),
        )
        .unwrap();
    }

    fn export_sample() -> PathBuf {
        let source = Database::open_in_memory().unwrap();
        put(&source, A, "old");
        put(&source, A, "[00:01.20]새 가사\n[00:01.20]New lyrics");
        put(&source, B, "행성\n\n별빛");
        let path = std::env::temp_dir().join(format!("melodesk-{}.json", rand::random::<u64>()));
        write_file(&source, &path, Export::Backup).unwrap();
        path
    }

    fn sample_json() -> serde_json::Value {
        let path = export_sample();
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn preview_json(db: &Database, pending: &Pending, json: &str) -> AppResult<Preview> {
        let path = std::env::temp_dir().join(format!("melodesk-{}.json", rand::random::<u64>()));
        std::fs::write(&path, json).unwrap();
        let result = preview(db, pending, path.clone());
        std::fs::remove_file(path).unwrap();
        result
    }

    fn prepare(db: &Database) -> Prepared {
        let path = export_sample();
        let pending = Pending::default();
        let summary = preview(db, &pending, path.clone()).unwrap();
        std::fs::remove_file(path).unwrap();
        assert!(take(&pending, "wrong").is_err());
        let prepared = take(&pending, &summary.token).unwrap();
        assert_eq!(
            summary.new_songs + summary.duplicates.len(),
            prepared.candidates.len()
        );
        assert_eq!(summary.duplicates.len(), prepared.existing.len());
        for duplicate in summary.duplicates {
            assert!(prepared.existing.contains_key(&duplicate.video_id));
            assert!(!duplicate.first_line.is_empty());
        }
        assert!(take(&pending, &summary.token).is_err());
        prepared
    }

    #[test]
    fn comparison_is_read_only_and_scoped_to_the_pending_conflict() {
        let db = Database::open_in_memory().unwrap();
        put(&db, A, "local");
        let plan = prepare(&db);
        let token = plan.token.clone();
        let pending = Arc::new(Mutex::new(Some(plan)));
        assert!(compare(&db, &pending, "wrong", A).is_err());
        assert!(compare(&db, &pending, &token, B).is_err());
        let pair = compare(&db, &pending, &token, A).unwrap();
        assert!(!pair.current.synced);
        assert_eq!(pair.current.lines[0].text, "local");
        assert!(pair.backup.synced);
        assert_eq!(pair.backup.lines[0].start_ms, 1200);
        assert_eq!(
            pair.backup.lines[0].translation.as_deref(),
            Some("New lyrics")
        );
        assert!(read_lyrics_history(&db, A).unwrap().is_empty());
        assert_eq!(
            read_lyrics(&db, A).unwrap().lyrics.unwrap().lines,
            pair.current.lines
        );
        let plan = take(&pending, &token).unwrap();
        assert!(compare(&db, &pending, &token, A).is_err());
        plan.apply(&db, HashSet::from([A.into()])).unwrap();
        assert_eq!(
            read_lyrics(&db, A).unwrap().lyrics.unwrap().lines,
            pair.backup.lines
        );
    }

    #[test]
    fn comparison_rejects_outdated_lyrics() {
        let db = Database::open_in_memory().unwrap();
        put(&db, A, "local");
        let plan = prepare(&db);
        let token = plan.token.clone();
        let pending = Arc::new(Mutex::new(Some(plan)));
        db.with_conn(|conn| {
            conn.execute(
                "update lyrics set updated_at='2000-01-01T00:00:00.000Z'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
        assert!(compare(&db, &pending, &token, A).is_err());
    }

    #[test]
    fn restoring_the_same_timestamp_invalidates_edit_compare_and_apply() {
        let db = Database::open_in_memory().unwrap();
        put(&db, A, "local");
        let mut backup = sample_json();
        backup["lyrics"].as_array_mut().unwrap().retain(|row| row["videoId"] == A);
        let timestamp = backup["lyrics"][0]["updatedAt"].as_str().unwrap();
        db.with_conn(|conn| {
            conn.execute("update lyrics set updated_at=?1 where video_id=?2", params![timestamp, A])?;
            Ok(())
        }).unwrap();
        let original = read_lyrics(&db, A).unwrap();
        let pending = Pending::default();
        let first = preview_json(&db, &pending, &backup.to_string()).unwrap();
        let restore = take(&pending, &first.token).unwrap();
        backup["lyrics"][0]["lines"][0]["text"] = "other backup".into();
        let stale = preview_json(&db, &pending, &backup.to_string()).unwrap();

        restore.apply(&db, HashSet::from([A.into()])).unwrap();
        assert!(compare(&db, &pending, &stale.token, A).is_err());
        assert!(take(&pending, &stale.token).unwrap().apply(&db, HashSet::from([A.into()])).is_err());
        assert!(save_lyrics(
            &db, A, LyricsSource::Manual, None, false, original.lyrics.unwrap().lines, original.lyrics_version,
        ).is_err());
        assert_eq!(read_lyrics(&db, A).unwrap().lyrics.unwrap().lines[0].text, "새 가사");
        assert_eq!(read_lyrics_history(&db, A).unwrap().len(), 1);
    }

    #[test]
    fn backup_cannot_recreate_a_song_saved_then_deleted_after_preview() {
        let db = Database::open_in_memory().unwrap();
        let stale = prepare(&db);
        put(&db, B, "removed");
        delete_lyrics(&db, B, current_version(&db, B)).unwrap();
        assert!(stale.apply(&db, HashSet::new()).is_err());
        assert!(read_lyrics(&db, A).unwrap().lyrics.is_none());
        assert!(read_lyrics(&db, B).unwrap().lyrics.is_none());
        assert_eq!(prepare(&db).apply(&db, HashSet::new()).unwrap().video_ids, [A, B]);
    }

    #[test]
    fn roundtrip_keep_overwrite_and_repeat() {
        let db = Database::open_in_memory().unwrap();
        put(&db, A, "local");
        let plan = prepare(&db);
        assert_eq!(plan.existing.len(), 1);
        let result = plan.apply(&db, HashSet::new()).unwrap();
        assert_eq!(result.video_ids, [B]);
        assert_eq!(read_lyrics(&db, A).unwrap().lyrics.unwrap().lines[0].text, "local");
        assert_eq!(
            read_lyrics(&db, B).unwrap().lyrics.unwrap().lines[1].stanza,
            Some(true)
        );
        let plan = prepare(&db);
        assert_eq!(plan.candidates.len(), 1);
        let result = plan.apply(&db, HashSet::from([A.into()])).unwrap();
        assert_eq!(result.video_ids, [A]);
        let restored = read_lyrics(&db, A).unwrap().lyrics.unwrap();
        assert_eq!(restored.lines[0].start_ms, 1200);
        assert_eq!(restored.lines[0].translation.as_deref(), Some("New lyrics"));
        assert_eq!(
            read_lyrics_history(&db, A).unwrap()[0].preview[0].text,
            "local"
        );
        let repeat = prepare(&db);
        assert!(repeat.existing.is_empty());
        assert!(repeat.candidates.is_empty());
        assert!(repeat
            .apply(&db, HashSet::new())
            .unwrap()
            .video_ids
            .is_empty());
        assert_eq!(read_lyrics_history(&db, A).unwrap().len(), 1);
    }

    #[test]
    fn only_selected_duplicates_are_replaced() {
        let db = Database::open_in_memory().unwrap();
        put(&db, A, "keep");
        put(&db, B, "replace");
        let plan = prepare(&db);
        let result = plan.apply(&db, HashSet::from([B.into()])).unwrap();
        assert_eq!(result.video_ids, [B]);
        assert_eq!(read_lyrics(&db, A).unwrap().lyrics.unwrap().lines[0].text, "keep");
        assert_eq!(read_lyrics(&db, B).unwrap().lyrics.unwrap().lines[0].text, "행성");
        assert_eq!(
            read_lyrics_history(&db, B).unwrap()[0].preview[0].text,
            "replace"
        );
    }

    #[test]
    fn reject_selections_outside_the_duplicate_list() {
        let db = Database::open_in_memory().unwrap();
        put(&db, A, "keep");
        let plan = prepare(&db);
        assert!(plan
            .apply(&db, HashSet::from([A.into(), B.into()]))
            .is_err());
        assert!(read_lyrics(&db, B).unwrap().lyrics.is_none());
        assert!(read_lyrics_history(&db, A).unwrap().is_empty());
    }

    #[test]
    fn source_changes_are_ignored_but_timing_and_translations_matter() {
        let db = Database::open_in_memory().unwrap();
        let lyrics = read_lyrics_text("[00:01.20]새 가사\n[00:01.20]New lyrics", "");
        save_lyrics(&db, A, LyricsSource::Lrclib, Some(42), true, lyrics.lines, 0).unwrap();
        let plan = prepare(&db);
        assert!(plan.existing.is_empty());
        assert_eq!(plan.candidates, [(B.to_owned(), 0)]);
        assert!(plan.apply(&db, HashSet::from([A.into()])).is_err());
        put(&db, A, "[00:01.30]새 가사\n[00:01.30]New lyrics");
        assert!(prepare(&db).existing.contains_key(A));
        put(&db, A, "[00:01.20]새 가사\n[00:01.20]Other translation");
        assert!(prepare(&db).existing.contains_key(A));
    }

    #[test]
    fn legacy_history_is_not_imported() {
        let db = Database::open_in_memory().unwrap();
        let mut json = sample_json();
        let mut previous = json["lyrics"][0].clone();
        previous["id"] = 1.into();
        previous["savedAt"] = previous["updatedAt"].clone();
        previous["lines"][0]["text"] = "old".into();
        json["history"] = serde_json::json!([previous]);
        let pending = Pending::default();
        let summary = preview_json(&db, &pending, &json.to_string()).unwrap();
        assert_eq!(summary.new_songs, 2);
        let result = take(&pending, &summary.token)
            .unwrap()
            .apply(&db, HashSet::new())
            .unwrap();
        assert_eq!(result.video_ids.len(), 2);
        assert!(read_lyrics_history(&db, A).unwrap().is_empty());
    }

    #[test]
    fn export_rejects_bad_metadata_and_excessive_nesting_even_in_ignored_fields() {
        let mut record = sample_json()["lyrics"][0].clone();
        record["createdAt"] = "2026-02-30T00:00:00.000Z".into();
        assert!(!valid_backup_record(&record.to_string()));
        record["createdAt"] = record["updatedAt"].clone();
        record["lines"][0]["extra"] = "nested".into();
        let raw = record.to_string();
        assert!(valid_backup_record(&raw));
        let deep = format!("{}0{}", "[".repeat(124), "]".repeat(124));
        assert!(!valid_backup_record(&raw.replace("\"nested\"", &deep)));
    }

    #[test]
    fn record_limit_is_per_song_even_with_escaped_delimiters_and_legacy_history() {
        let mut json = sample_json();
        // Pass through multiple read buffers, including quotes, slashes and
        // delimiters that must not reset the active record's budget.
        json["lyrics"][1]["lines"][0]["text"] = "가\"},\\[{ ".repeat(1_000).into();
        let song = &json["lyrics"][1];
        let limit = song.to_string().len();
        json["history"] = serde_json::json!([song, song]);
        let bytes = json.to_string();
        assert!(read_backup(bytes.as_bytes(), limit).is_ok());
        assert!(matches!(
            read_backup(bytes.as_bytes(), limit - 1),
            Err(AppError::User(message)) if message == TOO_LARGE
        ));
    }

    #[test]
    fn excessive_lines_do_not_replace_a_valid_preview() {
        let db = Database::open_in_memory().unwrap();
        let pending = Pending::default();
        let mut json = sample_json();
        let first = preview_json(&db, &pending, &json.to_string()).unwrap();
        // Keep the input compact: a byte limit alone would allow huge decoded vectors.
        json["lyrics"][1]["lines"] = "FLOOD".into();
        let lines = r#"{"startMs":0,"text":"a"},"#.repeat(160_000);
        let flood = json.to_string().replace(
            "\"FLOOD\"",
            &format!(r#"[{lines}{{"startMs":0,"text":"b"}}]"#),
        );
        assert!(matches!(
            preview_json(&db, &pending, &flood),
            Err(AppError::User(message)) if message == TOO_LARGE
        ));
        assert!(read_lyrics(&db, A).unwrap().lyrics.is_none());
        let plan = take(&pending, &first.token).unwrap();
        assert_eq!(plan.apply(&db, HashSet::new()).unwrap().video_ids, [A, B]);
        assert_eq!(read_lyrics(&db, B).unwrap().lyrics.unwrap().lines[0].text, "행성");
    }

    #[test]
    fn rollback_includes_archived_lyrics() {
        let db = Database::open_in_memory().unwrap();
        put(&db, A, "local");
        let plan = prepare(&db);
        db.with_conn(|conn| {
            conn.execute_batch(
                "create trigger fail before insert on lyrics when new.video_id='MDE00000002'
                begin select raise(abort,'test failure'); end;",
            )?;
            Ok(())
        })
        .unwrap();
        assert!(plan.apply(&db, HashSet::from([A.into()])).is_err());
        assert_eq!(read_lyrics(&db, A).unwrap().lyrics.unwrap().lines[0].text, "local");
        assert!(read_lyrics_history(&db, A).unwrap().is_empty());
        assert!(read_lyrics(&db, B).unwrap().lyrics.is_none());
    }

    #[test]
    fn reject_invalid_or_stale_backups_before_writing() {
        let db = Database::open_in_memory().unwrap();
        let pending = Pending::default();
        let mut json = sample_json();
        assert!(preview_json(&db, &pending, &format!("{json}[]")).is_err());
        json["version"] = 2.into();
        assert!(preview_json(&db, &pending, &json.to_string()).is_err());
        json["version"] = 1.into();
        json["lyrics"][1]["videoId"] = A.into();
        assert!(preview_json(&db, &pending, &json.to_string()).is_err());
        assert!(pending.lock().unwrap().is_none());
        let stale = prepare(&db);
        put(&db, A, "newer");
        assert!(stale.apply(&db, HashSet::new()).is_err());
        assert!(read_lyrics(&db, B).unwrap().lyrics.is_none());
    }
}
