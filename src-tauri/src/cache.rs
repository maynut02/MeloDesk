use crate::db::Database;
use crate::error::AppResult;
use crate::models::now_unix_ms;
use rusqlite::{params, OptionalExtension};
use serde::{de::DeserializeOwned, Serialize};
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

pub(crate) const LOOKUP_TTL_MS: u64 = 7 * 24 * 60 * 60 * 1000;
const MEM_CACHE_MAX: usize = 256;

struct MemCacheEntry {
    value: Arc<str>,
    expires_at: u64,
}

struct MemCacheState {
    entries: HashMap<String, MemCacheEntry>,
    order: VecDeque<String>,
}

impl MemCacheState {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn get(&mut self, key: &str, now: u64) -> Option<Arc<str>> {
        let entry = self.entries.get(key)?;
        if entry.expires_at > now {
            Some(Arc::clone(&entry.value))
        } else {
            self.entries.remove(key);
            self.order.retain(|k| k != key);
            None
        }
    }

    fn insert(&mut self, key: &str, value: Arc<str>, expires_at: u64, now: u64) {
        if let Some(existing) = self.entries.get_mut(key) {
            existing.value = value;
            existing.expires_at = expires_at;
            return;
        }
        if self.entries.len() >= MEM_CACHE_MAX {
            self.entries.retain(|_, v| v.expires_at > now);
            let entries = &self.entries;
            self.order.retain(|k| entries.contains_key(k));
            while self.entries.len() >= MEM_CACHE_MAX {
                let Some(oldest) = self.order.pop_front() else {
                    break;
                };
                self.entries.remove(&oldest);
            }
        }
        let owned_key = key.to_string();
        self.order.push_back(owned_key.clone());
        self.entries.insert(
            owned_key,
            MemCacheEntry { value, expires_at },
        );
    }

    fn remove(&mut self, key: &str) {
        if self.entries.remove(key).is_some() {
            self.order.retain(|k| k != key);
        }
    }

    fn prune(&mut self, now: u64) {
        let before = self.entries.len();
        self.entries.retain(|_, v| v.expires_at > now);
        if self.entries.len() != before {
            let entries = &self.entries;
            self.order.retain(|k| entries.contains_key(k));
        }
    }
}

struct InFlightGuard<'a> {
    in_flight: &'a Mutex<HashMap<String, watch::Sender<bool>>>,
    key: String,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        let tx = {
            let mut map = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
            map.remove(&self.key)
        };
        if let Some(tx) = tx {
            let _ = tx.send(true);
        }
    }
}

pub struct LookupCache {
    db: Arc<Database>,
    mem: Mutex<MemCacheState>,
    in_flight: Mutex<HashMap<String, watch::Sender<bool>>>,
}

impl LookupCache {
    pub fn new(db: Arc<Database>) -> Self {
        Self {
            db,
            mem: Mutex::new(MemCacheState::new()),
            in_flight: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn prune(&self) -> AppResult<()> {
        let now_u64 = now_unix_ms();
        {
            let mut mem = self.mem.lock().unwrap_or_else(|e| e.into_inner());
            mem.prune(now_u64);
        }
        let now = now_u64 as i64;
        self.db.with_conn(|conn| {
            let mut stmt = conn.prepare_cached("delete from lookup_cache where expires_at <= ?1")?;
            stmt.execute(params![now])?;
            Ok(())
        })
    }

    fn read_raw(&self, key: &str) -> AppResult<Option<Arc<str>>> {
        let now_u64 = now_unix_ms();
        {
            let mut mem = self.mem.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(hit) = mem.get(key, now_u64) {
                return Ok(Some(hit));
            }
        }
        let now = now_u64 as i64;
        let row: Option<(String, i64)> = self.db.with_conn(|conn| {
            let mut stmt = conn.prepare_cached(
                "select value, expires_at from lookup_cache where key = ?1 and expires_at > ?2",
            )?;
            let val = stmt
                .query_row(params![key, now], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            Ok(val)
        })?;
        let Some((val, expires_at)) = row else {
            return Ok(None);
        };
        let arc: Arc<str> = Arc::from(val);
        if expires_at > 0 {
            let mut mem = self.mem.lock().unwrap_or_else(|e| e.into_inner());
            mem.insert(key, Arc::clone(&arc), expires_at as u64, now_u64);
        }
        Ok(Some(arc))
    }

    fn write_raw(&self, key: &str, json: &str, keep_ms: u64) -> AppResult<()> {
        let now_u64 = now_unix_ms();
        let expires_u64 = now_u64.saturating_add(keep_ms);
        let expires_at = expires_u64 as i64;
        self.db.with_conn(|conn| {
            let mut stmt = conn.prepare_cached(
                "insert into lookup_cache (key, value, expires_at) values (?1, ?2, ?3)
                 on conflict (key) do update set value = excluded.value, expires_at = excluded.expires_at",
            )?;
            stmt.execute(params![key, json, expires_at])?;
            Ok(())
        })?;
        let mut mem = self.mem.lock().unwrap_or_else(|e| e.into_inner());
        mem.insert(key, Arc::from(json), expires_u64, now_u64);
        Ok(())
    }

    pub(crate) fn get_json<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        let raw = self.read_raw(key).ok()??;
        serde_json::from_str::<T>(&raw).ok()
    }

    pub(crate) fn set_json<T: Serialize>(&self, key: &str, value: &T, keep_ms: u64) {
        if keep_ms == 0 {
            return;
        }
        if let Ok(json) = serde_json::to_string(value) {
            let _ = self.write_raw(key, &json, keep_ms);
        }
    }

    pub(crate) fn remove(&self, key: &str) {
        let _ = self.db.with_conn(|conn| {
            let mut stmt = conn.prepare_cached("delete from lookup_cache where key = ?1")?;
            stmt.execute(params![key])?;
            Ok(())
        });
        let mut mem = self.mem.lock().unwrap_or_else(|e| e.into_inner());
        mem.remove(key);
    }

    pub(crate) async fn cached<T, F, Fut>(
        &self,
        key: &str,
        load: F,
        lifetime_ms: impl FnOnce(&T) -> u64,
    ) -> AppResult<T>
    where
        T: Serialize + DeserializeOwned,
        F: FnOnce() -> Fut,
        Fut: Future<Output = AppResult<T>>,
    {
        loop {
            if let Some(raw) = self.read_raw(key)? {
                if let Ok(parsed) = serde_json::from_str::<T>(&raw) {
                    return Ok(parsed);
                }
            }

            let waiter = {
                let mut map = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(existing) = map.get(key) {
                    Some(existing.subscribe())
                } else {
                    let (tx, _rx) = watch::channel(false);
                    map.insert(key.to_string(), tx);
                    None
                }
            };

            if let Some(mut rx) = waiter {
                let _ = rx.changed().await;
                continue;
            }

            // Guard guarantees cleanup & waiter wakeup even if this future is cancelled or panics.
            let _guard = InFlightGuard {
                in_flight: &self.in_flight,
                key: key.to_string(),
            };

            let result = load().await;

            if let Ok(ref value) = result {
                let keep_ms = lifetime_ms(value);
                if keep_ms > 0 {
                    if let Ok(json) = serde_json::to_string(value) {
                        let _ = self.write_raw(key, &json, keep_ms);
                    }
                }
            }

            return result;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[tokio::test]
    async fn single_flight_coalesces_concurrent_loads() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let cache = Arc::new(LookupCache::new(db));
        let loads = Arc::new(AtomicUsize::new(0));

        let mut handles = Vec::new();
        for _ in 0..16 {
            let c = Arc::clone(&cache);
            let l = Arc::clone(&loads);
            handles.push(tokio::spawn(async move {
                c.cached(
                    "test:singleflight",
                    || async {
                        l.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(30)).await;
                        Ok::<String, crate::error::AppError>("payload".to_string())
                    },
                    |_| LOOKUP_TTL_MS,
                )
                .await
                .unwrap()
            }));
        }

        for h in handles {
            assert_eq!(h.await.unwrap(), "payload");
        }
        assert_eq!(loads.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn dropping_cancelled_leader_wakes_waiter_without_deadlock() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let cache = Arc::new(LookupCache::new(db));
        let started = Arc::new(tokio::sync::Notify::new());

        let c1 = Arc::clone(&cache);
        let started_leader = Arc::clone(&started);
        let leader = tokio::spawn(async move {
            c1.cached(
                "test:cancel",
                || async {
                    started_leader.notify_one();
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    Ok::<String, crate::error::AppError>("never".to_string())
                },
                |_| LOOKUP_TTL_MS,
            )
            .await
        });

        started.notified().await;

        let c2 = Arc::clone(&cache);
        let waiter = tokio::spawn(async move {
            c2.cached(
                "test:cancel",
                || async { Ok::<String, crate::error::AppError>("recovered".to_string()) },
                |_| LOOKUP_TTL_MS,
            )
            .await
            .unwrap()
        });

        tokio::time::sleep(Duration::from_millis(15)).await;
        leader.abort();

        let res = tokio::time::timeout(Duration::from_secs(2), waiter)
            .await
            .expect("waiter must not hang after leader cancellation")
            .unwrap();
        assert_eq!(res, "recovered");
    }

    #[test]
    fn prune_removes_expired_and_keeps_live_entries() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let cache = LookupCache::new(Arc::clone(&db));
        db.with_conn(|conn| {
            conn.execute(
                "insert into lookup_cache (key, value, expires_at) values ('old', '\"x\"', 1)",
                [],
            )?;
            conn.execute(
                "insert into lookup_cache (key, value, expires_at) values ('live', '\"y\"', ?1)",
                params![(now_unix_ms() + 60_000) as i64],
            )?;
            Ok(())
        })
        .unwrap();

        cache.prune().unwrap();
        assert!(cache.read_raw("old").unwrap().is_none());
        assert_eq!(cache.read_raw("live").unwrap().as_deref(), Some("\"y\""));
        // Second read hits L1 memory cache with the exact same Arc allocation.
        let a = cache.read_raw("live").unwrap().unwrap();
        let b = cache.read_raw("live").unwrap().unwrap();
        assert!(Arc::ptr_eq(&a, &b));
    }

    #[test]
    fn mem_cache_respects_bound_and_prunes_expired_entries() {
        let mut mem = MemCacheState::new();
        let now = 1_000_000u64;
        for i in 0..(MEM_CACHE_MAX + 32) {
            mem.insert(&format!("k{i}"), Arc::from("v"), now + 60_000, now);
        }
        assert!(mem.entries.len() <= MEM_CACHE_MAX);
        assert!(mem.order.len() <= MEM_CACHE_MAX);
        assert!(mem.get("k0", now).is_none());
        assert_eq!(
            mem.get(&format!("k{}", MEM_CACHE_MAX + 31), now).as_deref(),
            Some("v")
        );
        mem.prune(now + 120_000);
        assert!(mem.entries.is_empty());
        assert!(mem.order.is_empty());
    }

    #[test]
    fn json_helpers_roundtrip_and_remove_from_mem_and_sqlite() {
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
        struct SampleCfg {
            version: String,
            visitor: Option<String>,
        }

        let db = Arc::new(Database::open_in_memory().unwrap());
        let cache = LookupCache::new(Arc::clone(&db));

        let sample = SampleCfg {
            version: "1.20261203.01.00".to_string(),
            visitor: Some("Cg_sample".to_string()),
        };

        // Zero TTL does not persist.
        cache.set_json("ytcfg:zero", &sample, 0);
        assert_eq!(cache.get_json::<SampleCfg>("ytcfg:zero"), None);

        // Positive TTL writes to both L1 mem and SQLite.
        cache.set_json("ytcfg:test", &sample, 60_000);
        assert_eq!(cache.get_json::<SampleCfg>("ytcfg:test"), Some(sample.clone()));

        // Fresh LookupCache sharing the same SQLite DB simulates cold restart (empty L1 mem).
        let cold_cache = LookupCache::new(Arc::clone(&db));
        assert_eq!(cold_cache.get_json::<SampleCfg>("ytcfg:test"), Some(sample));

        // Corrupt JSON in SQLite returns None gracefully without panicking.
        db.with_conn(|conn| {
            conn.execute(
                "insert into lookup_cache (key, value, expires_at) values ('ytcfg:bad', '{not-json', ?1)",
                params![(now_unix_ms() + 60_000) as i64],
            )?;
            Ok(())
        })
        .unwrap();
        assert_eq!(cache.get_json::<SampleCfg>("ytcfg:bad"), None);

        // remove() evicts from both L1 mem and SQLite.
        cache.remove("ytcfg:test");
        assert_eq!(cache.get_json::<SampleCfg>("ytcfg:test"), None);
        let after_remove = LookupCache::new(Arc::clone(&db));
        assert_eq!(after_remove.get_json::<SampleCfg>("ytcfg:test"), None);
    }
}
