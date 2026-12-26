use crate::db::Database;
use crate::error::{AppError, AppResult};
use crate::lyrics::{parse_manual_lyrics, MAX_MANUAL_CHARACTERS};
use crate::lyrics_restore::{valid_backup_record, MAX_LINES, MAX_RECORD_BYTES, MAX_SONGS, TOO_LARGE};
use crate::models::now_iso_string;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::AppHandle;

pub(crate) enum Export {
    Song {
        name: String,
        synced: bool,
        text: String,
    },
    Backup,
}

impl Export {
    fn extension(&self) -> &'static str {
        match self {
            Self::Song { synced: true, .. } => "lrc",
            Self::Song { synced: false, .. } => "txt",
            Self::Backup => "json",
        }
    }

    fn filename(&self) -> String {
        let stem = match self {
            Self::Backup => format!("MeloDesk-lyrics-{}", &now_iso_string()[..10]),
            Self::Song { name, .. } => {
                let clean: String = name
                    .chars()
                    .take(100)
                    .map(|ch| {
                        if ch.is_control() || r#"<>:"/\|?*"#.contains(ch) {
                            '_'
                        } else {
                            ch
                        }
                    })
                    .collect();
                let clean = clean.trim_matches([' ', '.']);
                let device = clean
                    .split('.')
                    .next()
                    .unwrap_or("")
                    .trim_end()
                    .to_ascii_uppercase();
                if clean.is_empty() {
                    "lyrics".to_owned()
                } else if matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                    || (device.starts_with("COM") || device.starts_with("LPT"))
                        && device.len() == 4
                        && device.as_bytes()[3].is_ascii_digit()
                {
                    format!("_{clean}")
                } else {
                    clean.to_owned()
                }
            }
        };
        format!("{stem}.{}", self.extension())
    }
}

// Serialize one record at a time from one snapshot. Never copy the database or its lookup cache.
fn backup(db: &Database, output: &mut impl Write) -> AppResult<()> {
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "select json_object('videoId',video_id,'source',source,'lrclibId',lrclib_id,
                'synced',json(case synced when 1 then 'true' else 'false' end),'lines',json(lines),
                'createdAt',created_at,'updatedAt',updated_at), json_array_length(lines)
             from lyrics order by video_id",
        )?;
        let mut rows = stmt.query([])?;
        write!(
            output,
            "{{\"format\":\"MeloDesk.lyrics\",\"version\":1,\"exportedAt\":\"{}\",\"lyrics\":[",
            now_iso_string()
        )?;
        let mut count = 0;
        while let Some(row) = rows.next()? {
            const INVALID: &str = "복원할 수 없는 가사가 있어 백업을 저장하지 않았습니다.";
            let record = row.get_ref(0)?.as_str().map_err(|_| AppError::user(INVALID))?;
            // Never replace a good backup with one the reader cannot open.
            if count == MAX_SONGS
                || record.len() > MAX_RECORD_BYTES
                || row.get::<_, usize>(1)? > MAX_LINES
            {
                return Err(AppError::user(TOO_LARGE));
            }
            if !valid_backup_record(record) {
                return Err(AppError::user(INVALID));
            }
            if count != 0 {
                output.write_all(b",")?;
            }
            output.write_all(record.as_bytes())?;
            count += 1;
        }
        if count == 0 {
            return Err(AppError::user("백업할 가사가 없습니다."));
        }
        // Older v1 readers require this key. Local edit history stays on this device.
        output.write_all(b"],\"history\":[]}\n")?;
        Ok(())
    })
}

pub(crate) fn write_file(db: &Database, path: &Path, export: Export) -> AppResult<()> {
    if !path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case(export.extension()))
    {
        return Err(AppError::user("파일 확장자를 확인해 주세요."));
    }
    if let Export::Song { text, synced, .. } = &export {
        // The file picker caps bytes before decoding and normalizes CRLF to LF before parsing.
        const INVALID: &str = "다시 열 수 없는 가사 파일입니다. 설정의 ‘백업 및 복원’에서 JSON으로 전체 백업해 주세요.";
        if text.len() > MAX_MANUAL_CHARACTERS * 4 + 3 {
            return Err(AppError::user(INVALID));
        }
        let normalized = text.replace("\r\n", "\n");
        if normalized.contains('\r')
            || !parse_manual_lyrics(&normalized).is_ok_and(|lyrics| lyrics.synced == *synced)
        {
            return Err(AppError::user(INVALID));
        }
    }
    let tmp = path.with_file_name(format!(".melodesk-{:016x}.tmp", rand::random::<u64>()));
    let file = File::create_new(&tmp)?;
    let result = (|| -> AppResult<()> {
        let mut output = BufWriter::new(file);
        match export {
            Export::Backup => backup(db, &mut output)?,
            Export::Song { text, .. } => output.write_all(text.as_bytes())?,
        }
        output.flush()?;
        output.get_ref().sync_all()?;
        drop(output);
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

pub(crate) async fn save(app: &AppHandle, db: Arc<Database>, export: Export) -> AppResult<bool> {
    let name = export.filename();
    let ext = export.extension();
    let Some(path) = choose_path(app, Some(name), ext).await? else {
        return Ok(false);
    };
    tokio::task::spawn_blocking(move || write_file(&db, &path, export))
        .await
        .map_err(|e| AppError::internal(e.to_string()))??;
    Ok(true)
}

#[cfg(windows)]
pub(crate) async fn choose_path(
    app: &AppHandle,
    name: Option<String>,
    ext: &'static str,
) -> AppResult<Option<PathBuf>> {
    use tauri::Manager;
    let win = app
        .get_webview_window("main")
        .ok_or_else(|| AppError::internal("main window missing"))?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    // The UI thread owns the window and has an initialized COM apartment.
    app.run_on_main_thread(move || {
        let result = win
            .hwnd()
            .map_err(|e| AppError::internal(e.to_string()))
            .and_then(|owner| {
                dialog(owner, name.as_deref(), ext).map_err(|e| AppError::internal(e.to_string()))
            });
        let _ = tx.send(result);
    })
    .map_err(|e| AppError::internal(e.to_string()))?;
    rx.await.map_err(|e| AppError::internal(e.to_string()))?
}

#[cfg(windows)]
fn dialog(
    owner: windows::Win32::Foundation::HWND,
    name: Option<&str>,
    ext: &str,
) -> windows::core::Result<Option<PathBuf>> {
    use std::os::windows::ffi::OsStringExt;
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::ERROR_CANCELLED;
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{
        Common::COMDLG_FILTERSPEC, FileOpenDialog, FileSaveDialog, IFileDialog, FOS_FILEMUSTEXIST,
        FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FOS_STRICTFILETYPES, SIGDN_FILESYSPATH,
    };
    let pattern = HSTRING::from(format!("*.{ext}"));
    let label = HSTRING::from(format!("{} (*.{ext})", ext.to_ascii_uppercase()));
    unsafe {
        let (class, flags) = if name.is_some() {
            (FileSaveDialog, FOS_OVERWRITEPROMPT | FOS_STRICTFILETYPES)
        } else {
            (FileOpenDialog, FOS_FILEMUSTEXIST)
        };
        let picker: IFileDialog = CoCreateInstance(&class, None, CLSCTX_INPROC_SERVER)?;
        picker.SetOptions(picker.GetOptions()? | FOS_FORCEFILESYSTEM | flags)?;
        picker.SetFileTypes(&[COMDLG_FILTERSPEC {
            pszName: PCWSTR(label.as_ptr()),
            pszSpec: PCWSTR(pattern.as_ptr()),
        }])?;
        picker.SetDefaultExtension(&HSTRING::from(ext))?;
        if let Some(name) = name {
            picker.SetFileName(&HSTRING::from(name))?;
        }
        match picker.Show(Some(owner)) {
            Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => return Ok(None),
            result => result?,
        }
        let raw = picker.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = std::ffi::OsString::from_wide(raw.as_wide());
        CoTaskMemFree(Some(raw.0.cast()));
        Ok(Some(path.into()))
    }
}

#[cfg(not(windows))]
pub(crate) async fn choose_path(
    _: &AppHandle,
    _: Option<String>,
    _: &'static str,
) -> AppResult<Option<PathBuf>> {
    Err(AppError::user("Windows에서 저장할 수 있습니다."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lyrics::read_lyrics_text;
    use crate::lyrics_store::{
        current_version, read_lyrics, read_lyrics_history, save_lyrics, save_translations,
        shift_saved_lyrics, ShiftLyricsResult,
    };
    use crate::models::LyricsSource;

    #[test]
    fn backup_contains_only_current_lyrics() {
        let db = Database::open_in_memory().unwrap();
        db.with_conn(|conn| {
            conn.execute(
                "insert into lookup_cache values ('private','cache-only',1)",
                [],
            )?;
            Ok(())
        })
        .unwrap();
        for n in 0..205 {
            let lyrics = read_lyrics_text("[00:01.20]첫 줄\n[00:03.00]", "");
            save_lyrics(
                &db,
                &format!("MDE{n:08}"),
                LyricsSource::Manual,
                None,
                true,
                lyrics.lines,
                0,
            )
            .unwrap();
        }
        save_translations(&db, "MDE00000000", &["First line"]).unwrap();
        let mut bytes = Vec::new();
        backup(&db, &mut bytes).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["version"], 1);
        assert_eq!(json["lyrics"].as_array().unwrap().len(), 205);
        assert_eq!(json["lyrics"][0]["synced"], true);
        assert_eq!(json["lyrics"][0]["lines"][0]["translation"], "First line");
        assert!(json["history"].as_array().unwrap().is_empty());
        assert!(!String::from_utf8(bytes).unwrap().contains("cache-only"));
    }

    #[test]
    fn unsafe_shift_or_invalid_legacy_row_cannot_destroy_a_restorable_backup() {
        let db = Database::open_in_memory().unwrap();
        let id = "MDE00000002";
        let path = std::env::temp_dir().join(format!("melodesk-{}.json", rand::random::<u64>()));
        for video_id in ["MDE00000001", id] {
            let mut lyrics = parse_manual_lyrics("[00:01.00]line").unwrap();
            lyrics.lines[0].end_ms = Some(9_007_199_254_740_991);
            save_lyrics(&db, video_id, LyricsSource::Manual, None, true, lyrics.lines, 0).unwrap();
        }
        write_file(&db, &path, Export::Backup).unwrap();
        let previous = fs::read(&path).unwrap();
        let version = current_version(&db, id);
        assert_eq!(
            shift_saved_lyrics(&db, id, 100, version).unwrap(),
            ShiftLyricsResult::Overflow
        );
        assert_eq!(current_version(&db, id), version);
        assert!(read_lyrics_history(&db, id).unwrap().is_empty());

        // Each invalid row comes after a valid streamed record. None may replace the old file.
        for lines in [
            r#"[{"startMs":1000,"endMs":9007199254740992,"text":"unsafe"}]"#,
            r#"[{"startMs":2000,"endMs":1000,"text":"backwards"}]"#,
            r#"[{"startMs":2000,"text":"later"},{"startMs":1000,"text":"earlier"}]"#,
            r#"[{"startMs":0,"text":"bad\u0000text"}]"#,
            r#"[{"text":"missing timestamp"}]"#,
        ] {
            db.with_conn(|conn| {
                conn.execute("update lyrics set lines=?1 where video_id=?2", [lines, id])?;
                Ok(())
            }).unwrap();
            assert!(matches!(write_file(&db, &path, Export::Backup), Err(AppError::User(_))));
            assert_eq!(fs::read(&path).unwrap(), previous);
        }

        let restored = Database::open_in_memory().unwrap();
        let pending = crate::lyrics_restore::Pending::default();
        let preview = crate::lyrics_restore::preview(&restored, &pending, path.clone()).unwrap();
        fs::remove_file(path).unwrap();
        let json = serde_json::to_value(preview).unwrap();
        crate::lyrics_restore::take(&pending, json["token"].as_str().unwrap())
            .unwrap()
            .apply(&restored, Default::default())
            .unwrap();
        assert_eq!(
            read_lyrics(&restored, id).unwrap().lyrics.unwrap().lines[0].end_ms,
            Some(9_007_199_254_740_991),
        );
    }

    #[test]
    fn unreadable_song_export_leaves_existing_file_untouched() {
        let db = Database::open_in_memory().unwrap();
        let path = std::env::temp_dir().join(format!("melodesk-{}.lrc", rand::random::<u64>()));
        let mut text = (0..2500)
            .map(|i| format!("[00:{i}]A\r\n[00:{i}]가\r\n"))
            .collect::<String>();
        let song = |text| Export::Song { name: "test".into(), synced: true, text };
        write_file(&db, &path, song(text.clone())).unwrap();
        text.push_str("[42:00.001]B\r\n[42:00.001]나\r\n");
        for invalid in [text, "[1440:00.001]A".into(), "plain".into(), "A".repeat(200_001)] {
            assert!(matches!(
                write_file(&db, &path, song(invalid)),
                Err(AppError::User(message)) if message.contains("JSON")
            ));
        }
        let kept = fs::read_to_string(&path).unwrap();
        assert_eq!(parse_manual_lyrics(&kept).unwrap().lines.len(), 2500);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn export_uses_safe_names_and_preserves_existing_files_on_error() {
        let db = Database::open_in_memory().unwrap();
        let existing =
            std::env::temp_dir().join(format!("melodesk-{}.json", rand::random::<u64>()));
        std::fs::write(&existing, "previous backup").unwrap();
        assert!(write_file(&db, &existing, Export::Backup).is_err());
        assert_eq!(fs::read_to_string(&existing).unwrap(), "previous backup");
        // A legacy database can contain records beyond the reader's limits.
        let lines = r#"{"startMs":0,"text":"a"},"#.repeat(MAX_LINES);
        db.with_conn(|conn| {
            conn.execute(
                "insert into lyrics (video_id,source,synced,lines,created_at,updated_at)
                 values ('MDE00000001','manual',0,?1,?2,?2)",
                [
                    format!(r#"[{lines}{{"startMs":0,"text":"b"}}]"#),
                    now_iso_string(),
                ],
            )?;
            Ok(())
        })
        .unwrap();
        assert!(matches!(
            write_file(&db, &existing, Export::Backup),
            Err(AppError::User(message)) if message == TOO_LARGE
        ));
        assert_eq!(fs::read_to_string(&existing).unwrap(), "previous backup");
        fs::remove_file(existing).unwrap();
        let song = |name: &str, synced| Export::Song {
            name: name.to_owned(),
            synced,
            text: "[00:01.20] 첫 줄\r\n".into(),
        };
        assert_eq!(song("..ab/c:d?", true).filename(), "ab_c_d_.lrc");
        assert_eq!(song("NUL", false).filename(), "_NUL.txt");
        let path = std::env::temp_dir().join(format!("melodesk-{}.lrc", rand::random::<u64>()));
        write_file(&db, &path, song("first", true)).unwrap();
        assert!(write_file(&db, &path, Export::Backup).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "[00:01.20] 첫 줄\r\n");
        fs::remove_file(path).unwrap();
    }
}
