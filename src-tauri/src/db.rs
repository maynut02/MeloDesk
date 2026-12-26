use crate::error::AppResult;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::path::Path;
use std::sync::Mutex;

const SCHEMA_VERSION: i64 = 5;

const VIDEO_ID_CHECK: &str = "check (length(video_id) = 11 and video_id not glob '*[^A-Za-z0-9_-]*')";

const LYRICS_COLUMNS: &str = r#"
  source     text not null check (source in ('manual', 'lrclib', 'ytmusic', 'netease', 'qqmusic')),
  lrclib_id  integer check ((source = 'lrclib') = (lrclib_id is not null)),
  lines      text not null check (json_valid(lines) and json_type(lines) = 'array' and json_array_length(lines) > 0),
  synced     integer not null default 1 check (synced in (0, 1))"#;

fn lyrics_table_sql(name: &str) -> String {
    format!(
        r#"
create table if not exists {name} (
  video_id   text primary key {VIDEO_ID_CHECK},{LYRICS_COLUMNS},
  created_at text not null,
  updated_at text not null
) strict;"#
    )
}

fn history_table_sql(name: &str) -> String {
    format!(
        r#"
create table if not exists {name} (
  id               integer primary key autoincrement,
  video_id         text not null {VIDEO_ID_CHECK},{LYRICS_COLUMNS},
  saved_at         text not null,
  line_count       integer,
  translated_count integer,
  preview_json     text
) strict;"#
    )
}

const LOOKUP_CACHE_SQL: &str = r#"
create table if not exists lookup_cache (
  key        text primary key,
  value      text not null,
  expires_at integer not null
) strict;"#;

const INDEXES_SQL: &str = "
create index if not exists lyrics_history_video_id_idx on lyrics_history (video_id, id desc);
create index if not exists lyrics_updated_at_idx on lyrics (updated_at desc, video_id);
create index if not exists lookup_cache_expires_at_idx on lookup_cache (expires_at);
";

const ADD_SYNCED_SQL: &str =
    "add column synced integer not null default 1 check (synced in (0, 1))";

struct TableDef {
    name: &'static str,
    create: fn(&str) -> String,
    columns: &'static str,
}

const LYRICS_TABLES: &[TableDef] = &[
    TableDef {
        name: "lyrics",
        create: lyrics_table_sql,
        columns: "video_id, source, lrclib_id, lines, synced, created_at, updated_at",
    },
    TableDef {
        name: "lyrics_history",
        create: history_table_sql,
        columns: "id, video_id, source, lrclib_id, lines, synced, saved_at",
    },
];

pub struct Database {
    conn: Mutex<Connection>,
}

impl Database {
    pub fn open(file: &Path) -> AppResult<Self> {
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut conn = Connection::open(file)?;
        Self::init(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    #[cfg(test)]
    pub fn open_in_memory() -> AppResult<Self> {
        let mut conn = Connection::open_in_memory()?;
        Self::init(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn init(conn: &mut Connection) -> AppResult<()> {
        conn.execute_batch(
            "pragma journal_mode = wal;
             pragma synchronous = normal;
             pragma temp_store = memory;
             pragma busy_timeout = 5000;
             pragma cache_size = -4000;",
        )?;

        // Fast startup path: already-migrated databases skip all 10 DDL/schema inspection queries.
        let version: i64 = conn.query_row("pragma user_version", [], |r| r.get(0))?;
        if version == SCHEMA_VERSION {
            return Ok(());
        }

        let schema = format!(
            "{}\n{}\n{}",
            lyrics_table_sql("lyrics"),
            history_table_sql("lyrics_history"),
            LOOKUP_CACHE_SQL
        );
        conn.execute_batch(&schema)?;

        for table in LYRICS_TABLES {
            let has_synced: Option<i64> = conn
                .query_row(
                    "select 1 from pragma_table_info(?1) where name = 'synced'",
                    params![table.name],
                    |row| row.get(0),
                )
                .optional()?;
            if has_synced.is_none() {
                conn.execute_batch(&format!("alter table {} {};", table.name, ADD_SYNCED_SQL))?;
            }
        }

        let mut to_rebuild: Vec<&TableDef> = Vec::new();
        for table in LYRICS_TABLES {
            let sql: Option<String> = conn
                .query_row(
                    "select sql from sqlite_master where type = 'table' and name = ?1",
                    params![table.name],
                    |row| row.get(0),
                )
                .optional()?;
            let schema_sql = sql.as_deref().unwrap_or("");
            if !schema_sql.contains("'ytmusic'")
                || !schema_sql.contains("'netease'")
                || !schema_sql.contains("'qqmusic'")
            {
                to_rebuild.push(table);
            }
        }

        if !to_rebuild.is_empty() {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for table in to_rebuild {
                rebuild(&tx, table)?;
            }
            tx.commit()?;
        }

        for (col, ddl) in [
            ("line_count", "add column line_count integer"),
            ("translated_count", "add column translated_count integer"),
            ("preview_json", "add column preview_json text"),
        ] {
            let has_col: Option<i64> = conn
                .query_row(
                    "select 1 from pragma_table_info('lyrics_history') where name = ?1",
                    params![col],
                    |row| row.get(0),
                )
                .optional()?;
            if has_col.is_none() {
                conn.execute_batch(&format!("alter table lyrics_history {ddl};"))?;
            }
        }

        backfill_history_summaries(conn)?;

        conn.execute_batch(INDEXES_SQL)?;

        // Backups preserve updated_at, and several writes can share one millisecond.
        // Keep an independent revision even after deletion so an old "absent"
        // snapshot cannot recreate lyrics after an intervening save and delete.
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(
            "create table if not exists lyrics_versions (
                version integer primary key autoincrement,
                video_id text not null unique
             ) strict;
             insert or ignore into lyrics_versions(video_id) select video_id from lyrics;",
        )?;
        for (operation, row) in [("insert", "new"), ("update", "new"), ("delete", "old")] {
            tx.execute_batch(&format!(
                "create trigger if not exists lyrics_version_{operation} after {operation} on lyrics
                 begin
                   insert into lyrics_versions(video_id) values ({row}.video_id)
                   on conflict(video_id) do update set version = excluded.version;
                 end;"
            ))?;
        }
        tx.execute_batch(&format!("pragma user_version = {SCHEMA_VERSION};"))?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn with_conn<T, F>(&self, f: F) -> AppResult<T>
    where
        F: FnOnce(&Connection) -> AppResult<T>,
    {
        let guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        f(&guard)
    }

    pub(crate) fn with_tx<T, F>(&self, f: F) -> AppResult<T>
    where
        F: FnOnce(&rusqlite::Transaction<'_>) -> AppResult<T>,
    {
        let mut guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let tx = guard.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = f(&tx)?;
        tx.commit()?;
        Ok(result)
    }
}

fn rebuild(tx: &rusqlite::Transaction<'_>, table: &TableDef) -> AppResult<()> {
    let moved = format!("{}_rebuild", table.name);
    let has_seq_table: Option<i64> = tx
        .query_row(
            "select 1 from sqlite_master where type = 'table' and name = 'sqlite_sequence'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let used: Option<i64> = if has_seq_table.is_some() {
        tx.query_row(
            "select seq from sqlite_sequence where name = ?1",
            params![table.name],
            |row| row.get(0),
        )
        .optional()?
    } else {
        None
    };

    tx.execute_batch(&(table.create)(&moved))?;
    tx.execute_batch(&format!(
        "insert into {moved} ({cols}) select {cols} from {name};
         drop table {name};
         alter table {moved} rename to {name};",
        cols = table.columns,
        name = table.name
    ))?;

    if let Some(seq) = used {
        tx.execute(
            "delete from sqlite_sequence where name in (?1, ?2)",
            params![table.name, moved],
        )?;
        tx.execute(
            "insert into sqlite_sequence (name, seq) values (?1, ?2)",
            params![table.name, seq],
        )?;
    }
    Ok(())
}

fn backfill_history_summaries(conn: &mut Connection) -> AppResult<()> {
    let pending: Vec<(i64, String)> = {
        let mut stmt =
            conn.prepare("select id, lines from lyrics_history where preview_json is null")?;
        let mut rows = stmt.query([])?;
        let mut list = Vec::new();
        while let Some(row) = rows.next()? {
            list.push((row.get(0)?, row.get(1)?));
        }
        list
    };
    if pending.is_empty() {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    {
        let mut upd = tx.prepare(
            "update lyrics_history
             set line_count = ?1, translated_count = ?2, preview_json = ?3
             where id = ?4",
        )?;
        for (id, lines_json) in pending {
            if let Ok(lines) = serde_json::from_str::<Vec<crate::models::LyricLine>>(&lines_json) {
                let (line_count, translated_count, preview_json) =
                    crate::lyrics_store::compute_history_summary(&lines)?;
                upd.execute(params![line_count, translated_count, preview_json, id])?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_legacy_schema_without_synced_or_ytmusic() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            r#"
            create table lyrics (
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
            ) strict;
            insert into lyrics values ('dQw4w9WgXcQ', 'manual', null, '[{"startMs":0,"text":"hi"}]', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
            insert into lyrics_history (video_id, source, lrclib_id, lines, saved_at) values ('dQw4w9WgXcQ', 'manual', null, '[{"startMs":0,"text":"old"}]', '2026-01-01T00:00:00.000Z');
            delete from lyrics_history;
            "#,
        )
        .unwrap();

        Database::init(&mut conn).unwrap();
        // Verify ytmusic, netease, and qqmusic are now accepted and sequence preserved (>= 1)
        conn.execute(
            "insert into lyrics values ('12345678901', 'ytmusic', null, '[{\"startMs\":0,\"text\":\"ok\"}]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "insert into lyrics values ('12345678902', 'netease', null, '[{\"startMs\":1000,\"text\":\"ok\"}]', 1, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "insert into lyrics values ('12345678903', 'qqmusic', null, '[{\"startMs\":1000,\"text\":\"ok\"}]', 1, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z')",
            [],
        )
        .unwrap();
        let synced: i64 = conn
            .query_row("select synced from lyrics where video_id = 'dQw4w9WgXcQ'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(synced, 1);
        let seq: i64 = conn
            .query_row("select seq from sqlite_sequence where name = 'lyrics_history'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(seq, 1);
    }

    #[test]
    fn v4_migration_versions_existing_lyrics_and_preserves_tombstones_on_reinit() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(&lyrics_table_sql("lyrics")).unwrap();
        conn.execute_batch(
            r#"pragma user_version = 4;
               insert into lyrics values ('abcdefghijk', 'manual', null,
                 '[{"startMs":0,"text":"before"}]', 0, 'old', 'old');"#,
        ).unwrap();
        Database::init(&mut conn).unwrap();
        let version = crate::lyrics_store::lyrics_version(&conn, "abcdefghijk").unwrap();
        assert_ne!(version, 0);
        conn.execute("delete from lyrics where video_id = 'abcdefghijk'", []).unwrap();
        let deleted = crate::lyrics_store::lyrics_version(&conn, "abcdefghijk").unwrap();
        assert_ne!(version, deleted);
        Database::init(&mut conn).unwrap();
        assert_eq!(crate::lyrics_store::lyrics_version(&conn, "abcdefghijk").unwrap(), deleted);
        assert_ne!(deleted, 0);
    }

    #[test]
    fn configures_wal_pragmas_and_covering_indexes() {
        let dir = std::env::temp_dir().join(format!(
            "ytm-db-pragma-test-{}-{}",
            std::process::id(),
            crate::models::now_unix_ms()
        ));
        let db_path = dir.join("test.db");
        let db = Database::open(&db_path).unwrap();

        db.with_conn(|conn| {
            let mode: String = conn.query_row("pragma journal_mode", [], |r| r.get(0))?;
            assert_eq!(mode.to_ascii_lowercase(), "wal");
            let sync: i64 = conn.query_row("pragma synchronous", [], |r| r.get(0))?;
            assert_eq!(sync, 1); // NORMAL = 1
            let temp: i64 = conn.query_row("pragma temp_store", [], |r| r.get(0))?;
            assert_eq!(temp, 2); // MEMORY = 2
            let timeout: i64 = conn.query_row("pragma busy_timeout", [], |r| r.get(0))?;
            assert_eq!(timeout, 5000);
            let cache: i64 = conn.query_row("pragma cache_size", [], |r| r.get(0))?;
            assert_eq!(cache, -4000);

            let mut list_stmt = conn.prepare(
                "EXPLAIN QUERY PLAN select video_id from lyrics order by updated_at desc, video_id limit 50",
            )?;
            let list_plan: Vec<String> = list_stmt
                .query_map([], |r| r.get::<_, String>(3))?
                .filter_map(Result::ok)
                .collect();
            let list_joined = list_plan.join(" | ");
            assert!(
                list_joined.contains("lyrics_updated_at_idx"),
                "expected covering index scan, got: {list_joined}"
            );
            assert!(
                !list_joined.contains("TEMP B-TREE"),
                "unexpected temp b-tree sort: {list_joined}"
            );

            let mut prune_stmt = conn.prepare(
                "EXPLAIN QUERY PLAN delete from lookup_cache where expires_at <= 1000",
            )?;
            let prune_plan: Vec<String> = prune_stmt
                .query_map([], |r| r.get::<_, String>(3))?
                .filter_map(Result::ok)
                .collect();
            let prune_joined = prune_plan.join(" | ");
            assert!(
                prune_joined.contains("lookup_cache_expires_at_idx"),
                "expected expires_at index scan, got: {prune_joined}"
            );
            let version: i64 = conn.query_row("pragma user_version", [], |r| r.get(0))?;
            assert_eq!(version, SCHEMA_VERSION);
            Ok(())
        })
        .unwrap();

        drop(db);
        // Reopening an already-initialized database hits the user_version fast path.
        let reopened = Database::open(&db_path).unwrap();
        reopened
            .with_conn(|conn| {
                let version: i64 = conn.query_row("pragma user_version", [], |r| r.get(0))?;
                assert_eq!(version, SCHEMA_VERSION);
                Ok(())
            })
            .unwrap();
        drop(reopened);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
