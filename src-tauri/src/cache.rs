use crate::db::Database;
use crate::error::AppResult;
use crate::models::now_unix_ms;
use rusqlite::{params, OptionalExtension};
use serde::{de::DeserializeOwned, Serialize};
use std::any::Any;
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

pub(crate) const LOOKUP_TTL_MS: u64 = 7 * 24 * 60 * 60 * 1000;
const MEM_CACHE_MAX: usize = 256;

type AnyArc = Arc<dyn Any + Send + Sync>;

struct MemCacheEntry {
    value: AnyArc,
    expires_at: u64,
}

struct MemCacheState {
    entries: HashMap<String, MemCacheEntry>,
    order: VecDeque<String>,
}

/// Shared FIFO pruning & bounded-capacity eviction used by both `MemCacheState` and `SessionCacheState`.
fn evict_fifo_if_full<V>(
    entries: &mut HashMap<String, V>,
    order: &mut VecDeque<String>,
    max_len: usize,
    is_live: impl Fn(&V) -> bool,
) {
    if entries.len() < max_len {
        return;
    }
    entries.retain(|_, v| is_live(v));
    order.retain(|k| entries.contains_key(k));
    while entries.len() >= max_len {
        let Some(oldest) = order.pop_front() else {
            break;
        };
        entries.remove(&oldest);
    }
}

impl MemCacheState {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn get_live(&mut self, key: &str, now: u64) -> Option<&mut MemCacheEntry> {
        let expired = self.entries.get(key).is_some_and(|e| e.expires_at <= now);
        if expired {
            self.remove(key);
            return None;
        }
        self.entries.get_mut(key)
    }

    fn get_typed<T: Send + Sync + 'static>(&mut self, key: &str, now: u64) -> Option<Arc<T>> {
        let entry = self.get_live(key, now)?;
        Arc::downcast::<T>(Arc::clone(&entry.value)).ok()
    }

    fn insert(&mut self, key: &str, value: AnyArc, expires_at: u64, now: u64) {
        if let Some(existing) = self.entries.get_mut(key) {
            existing.value = value;
            existing.expires_at = expires_at;
            return;
        }
        evict_fifo_if_full(&mut self.entries, &mut self.order, MEM_CACHE_MAX, |v| {
            v.expires_at > now
        });
        let owned_key = key.to_string();
        self.order.push_back(owned_key.clone());
        self.entries.insert(owned_key, MemCacheEntry { value, expires_at });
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

#[inline]
fn clamp_expires(now_u64: u64, keep_ms: u64) -> (u64, i64) {
    let expires_u64 = now_u64.saturating_add(keep_ms).min(i64::MAX as u64);
    (expires_u64, expires_u64 as i64)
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
        let now_u64 = now_unix_ms().min(i64::MAX as u64);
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

    fn read_sqlite(&self, key: &str, now_u64: u64) -> AppResult<Option<(String, u64)>> {
        let now = now_u64.min(i64::MAX as u64) as i64;
        let row: Option<(String, i64)> = self.db.with_conn(|conn| {
            let mut stmt = conn.prepare_cached(
                "select value, expires_at from lookup_cache where key = ?1 and expires_at > ?2",
            )?;
            let val = stmt
                .query_row(params![key, now], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            Ok(val)
        })?;
        Ok(row.and_then(|(val, exp)| (exp > 0).then_some((val, exp as u64))))
    }

    fn write_sqlite(&self, key: &str, json: &str, expires_at: i64) -> AppResult<()> {
        self.db.with_conn(|conn| {
            let mut stmt = conn.prepare_cached(
                "insert into lookup_cache (key, value, expires_at) values (?1, ?2, ?3)
                 on conflict (key) do update set value = excluded.value, expires_at = excluded.expires_at",
            )?;
            stmt.execute(params![key, json, expires_at])?;
            Ok(())
        })
    }

    fn read_typed<T: DeserializeOwned + Send + Sync + 'static>(
        &self,
        key: &str,
    ) -> AppResult<Option<Arc<T>>> {
        let now_u64 = now_unix_ms().min(i64::MAX as u64);
        {
            let mut mem = self.mem.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(typed) = mem.get_typed::<T>(key, now_u64) {
                return Ok(Some(typed));
            }
        }

        let Some((val, expires_u64)) = self.read_sqlite(key, now_u64)? else {
            return Ok(None);
        };
        let Ok(parsed) = serde_json::from_str::<T>(&val) else {
            return Ok(None);
        };
        let arc = Arc::new(parsed);
        let mut mem = self.mem.lock().unwrap_or_else(|e| e.into_inner());
        mem.insert(key, Arc::clone(&arc) as AnyArc, expires_u64, now_u64);
        Ok(Some(arc))
    }

    fn write_typed<T: Serialize + Send + Sync + 'static>(
        &self,
        key: &str,
        value: Arc<T>,
        keep_ms: u64,
    ) -> AppResult<()> {
        let json = serde_json::to_string(value.as_ref())?;
        let now_u64 = now_unix_ms().min(i64::MAX as u64);
        let (expires_u64, expires_at) = clamp_expires(now_u64, keep_ms);
        self.write_sqlite(key, &json, expires_at)?;
        let mut mem = self.mem.lock().unwrap_or_else(|e| e.into_inner());
        mem.insert(key, value as AnyArc, expires_u64, now_u64);
        Ok(())
    }

    pub(crate) fn get_arc<T: DeserializeOwned + Send + Sync + 'static>(
        &self,
        key: &str,
    ) -> Option<Arc<T>> {
        self.read_typed::<T>(key).ok()?
    }

    pub(crate) fn get_json<T: DeserializeOwned + Clone + Send + Sync + 'static>(
        &self,
        key: &str,
    ) -> Option<T> {
        self.get_arc::<T>(key).map(|arc| (*arc).clone())
    }

    pub(crate) fn set_json<T: Serialize + Clone + Send + Sync + 'static>(
        &self,
        key: &str,
        value: &T,
        keep_ms: u64,
    ) {
        if keep_ms == 0 {
            return;
        }
        let _ = self.write_typed(key, Arc::new(value.clone()), keep_ms);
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

    pub(crate) async fn cached_arc<T, F, Fut>(
        &self,
        key: &str,
        load: F,
        lifetime_ms: impl FnOnce(&T) -> u64,
    ) -> AppResult<Arc<T>>
    where
        T: Serialize + DeserializeOwned + Send + Sync + 'static,
        F: FnOnce() -> Fut,
        Fut: Future<Output = AppResult<T>>,
    {
        loop {
            if let Some(hit) = self.read_typed::<T>(key)? {
                return Ok(hit);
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

            let value = load().await?;
            let keep_ms = lifetime_ms(&value);
            let arc = Arc::new(value);
            if keep_ms > 0 {
                let _ = self.write_typed(key, Arc::clone(&arc), keep_ms);
            }

            return Ok(arc);
        }
    }

    pub(crate) async fn cached<T, F, Fut>(
        &self,
        key: &str,
        load: F,
        lifetime_ms: impl FnOnce(&T) -> u64,
    ) -> AppResult<T>
    where
        T: Serialize + DeserializeOwned + Clone + Send + Sync + 'static,
        F: FnOnce() -> Fut,
        Fut: Future<Output = AppResult<T>>,
    {
        let arc = self.cached_arc(key, load, lifetime_ms).await?;
        Ok(Arc::try_unwrap(arc).unwrap_or_else(|shared| (*shared).clone()))
    }
}

// ---------------------------------------------------------------------------
// Unified monotonic session-scoped TTL + FIFO + single-flight RAM cache
// ---------------------------------------------------------------------------

struct SessionSlot<V> {
    at: Instant,
    value: V,
}

struct SessionInFlight {
    flight_id: u64,
    tx: watch::Sender<bool>,
}

struct SessionCacheState<V> {
    session_id: u64,
    clear_gen: u64,
    next_flight_id: u64,
    ttl: Duration,
    max_entries: usize,
    entries: HashMap<String, SessionSlot<V>>,
    order: VecDeque<String>,
    in_flight: HashMap<String, SessionInFlight>,
}

impl<V: Clone> SessionCacheState<V> {
    fn new(ttl: Duration, max_entries: usize) -> Self {
        Self {
            session_id: 0,
            clear_gen: 0,
            next_flight_id: 1,
            ttl,
            max_entries,
            entries: HashMap::new(),
            order: VecDeque::new(),
            in_flight: HashMap::new(),
        }
    }

    /// Monotonic session guard (BE-02): advances on `sid > session_id`, accepts `sid == session_id`,
    /// and rejects stale `sid < session_id` without mutating or wiping the newer session.
    fn accept_session(&mut self, sid: u64) -> bool {
        if sid < self.session_id {
            return false;
        }
        if sid > self.session_id {
            self.session_id = sid;
            self.clear_entries_and_flights();
        }
        true
    }

    fn clear_entries_and_flights(&mut self) {
        self.clear_gen = self.clear_gen.wrapping_add(1);
        self.entries.clear();
        self.order.clear();
        for (_, flight) in self.in_flight.drain() {
            let _ = flight.tx.send(true);
        }
    }

    fn get(&mut self, key: &str) -> Option<V> {
        let expired = self
            .entries
            .get(key)
            .is_some_and(|slot| slot.at.elapsed() >= self.ttl);
        if expired {
            self.remove(key);
            return None;
        }
        self.entries.get(key).map(|slot| slot.value.clone())
    }

    fn insert(&mut self, key: String, value: V) {
        let now = Instant::now();
        let existed = self.entries.contains_key(&key);
        if !existed {
            let ttl = self.ttl;
            evict_fifo_if_full(&mut self.entries, &mut self.order, self.max_entries, |v| {
                now.duration_since(v.at) < ttl
            });
        } else {
            self.order.retain(|k| k != &key);
        }
        self.entries.insert(key.clone(), SessionSlot { at: now, value });
        self.order.push_back(key);
    }

    fn remove(&mut self, key: &str) {
        if self.entries.remove(key).is_some() {
            self.order.retain(|k| k != key);
        }
    }

    fn retain_keys(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.clear_gen = self.clear_gen.wrapping_add(1);
        let before = self.entries.len();
        self.entries.retain(|k, _| keep(k));
        if self.entries.len() != before {
            let entries = &self.entries;
            self.order.retain(|k| entries.contains_key(k));
        }
    }
}

struct SessionInFlightGuard<'a, V: Clone> {
    state: &'a Mutex<SessionCacheState<V>>,
    key: String,
    flight_id: u64,
    tx: Option<watch::Sender<bool>>,
}

impl<V: Clone> Drop for SessionInFlightGuard<'_, V> {
    fn drop(&mut self) {
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard
                .in_flight
                .get(&self.key)
                .is_some_and(|e| e.flight_id == self.flight_id)
            {
                guard.in_flight.remove(&self.key);
            }
        }
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(true);
        }
    }
}

pub(crate) struct SessionCache<V: Clone> {
    state: Mutex<SessionCacheState<V>>,
}

impl<V: Clone> SessionCache<V> {
    pub(crate) fn new(ttl: Duration, max_entries: usize) -> Self {
        Self {
            state: Mutex::new(SessionCacheState::new(ttl, max_entries)),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SessionCacheState<V>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn clear(&self) {
        self.lock().clear_entries_and_flights();
    }

    pub(crate) fn advance_session(&self, sid: u64) {
        let mut guard = self.lock();
        if sid > guard.session_id {
            guard.session_id = sid;
        }
        guard.clear_entries_and_flights();
    }

    pub(crate) fn bump_gen(&self) {
        let mut guard = self.lock();
        guard.clear_gen = guard.clear_gen.wrapping_add(1);
    }

    pub(crate) fn remove(&self, key: &str) {
        self.lock().remove(key);
    }

    pub(crate) fn retain_keys(&self, keep: impl FnMut(&str) -> bool) {
        self.lock().retain_keys(keep);
    }

    pub(crate) fn contains_for_session(&self, sid: u64, key: &str) -> bool {
        let guard = self.lock();
        guard.session_id == sid && guard.entries.contains_key(key)
    }

    pub(crate) fn insert_for_session(&self, sid: u64, key: String, value: V) {
        let mut guard = self.lock();
        if guard.session_id == sid {
            guard.insert(key, value);
        }
    }

    pub(crate) fn remove_for_session(&self, sid: u64, key: &str) {
        let mut guard = self.lock();
        if guard.session_id == sid {
            guard.remove(key);
        }
    }

    #[cfg(test)]
    pub(crate) fn entry_count(&self) -> usize {
        self.lock().entries.len()
    }

    #[cfg(test)]
    pub(crate) fn order_len(&self) -> usize {
        self.lock().order.len()
    }

    #[cfg(test)]
    pub(crate) fn contains_key(&self, key: &str) -> bool {
        self.lock().entries.contains_key(key)
    }

    #[cfg(test)]
    pub(crate) fn insert_direct(&self, key: String, value: V) {
        self.lock().insert(key, value);
    }

    pub(crate) async fn get_or_load<F, Fut>(&self, sid: u64, key: &str, load: F) -> AppResult<V>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = AppResult<(V, bool)>>,
    {
        enum Action<V> {
            Hit(V),
            Wait(watch::Receiver<bool>),
            Lead {
                tx: watch::Sender<bool>,
                flight_id: u64,
                gen: u64,
            },
            Bypass,
        }

        loop {
            let action = {
                let mut guard = self.lock();
                if !guard.accept_session(sid) {
                    Action::Bypass
                } else if let Some(val) = guard.get(key) {
                    Action::Hit(val)
                } else if let Some(flight) = guard.in_flight.get(key) {
                    Action::Wait(flight.tx.subscribe())
                } else {
                    let (tx, _rx) = watch::channel(false);
                    let flight_id = guard.next_flight_id;
                    guard.next_flight_id = guard.next_flight_id.wrapping_add(1).max(1);
                    guard.in_flight.insert(
                        key.to_string(),
                        SessionInFlight {
                            flight_id,
                            tx: tx.clone(),
                        },
                    );
                    Action::Lead {
                        tx,
                        flight_id,
                        gen: guard.clear_gen,
                    }
                }
            };

            match action {
                Action::Hit(val) => return Ok(val),
                Action::Wait(mut rx) => {
                    let _ = rx.changed().await;
                }
                Action::Bypass => {
                    let (val, _) = load().await?;
                    return Ok(val);
                }
                Action::Lead { tx, flight_id, gen } => {
                    let _guard = SessionInFlightGuard {
                        state: &self.state,
                        key: key.to_string(),
                        flight_id,
                        tx: Some(tx),
                    };
                    let (val, should_cache) = load().await?;
                    if should_cache {
                        let mut guard = self.lock();
                        if guard.session_id == sid && guard.clear_gen == gen {
                            guard.insert(key.to_string(), val.clone());
                        }
                    }
                    return Ok(val);
                }
            }
        }
    }
}

impl SessionCache<AnyArc> {
    pub(crate) async fn get_or_load_typed<T, F, Fut>(
        &self,
        sid: u64,
        key: &str,
        load: F,
    ) -> AppResult<Arc<T>>
    where
        T: Send + Sync + 'static,
        F: FnOnce() -> Fut,
        Fut: Future<Output = AppResult<(Arc<T>, bool)>>,
    {
        let raw = self
            .get_or_load(sid, key, || async {
                let (val, should_cache) = load().await?;
                Ok((val as AnyArc, should_cache))
            })
            .await?;
        Arc::downcast::<T>(raw).map_err(|_| {
            crate::error::AppError::internal(format!("typed session cache mismatch for {key}"))
        })
    }

    pub(crate) fn patch_typed<T: Clone + Send + Sync + 'static>(
        &self,
        key: &str,
        f: impl FnOnce(&mut T),
    ) {
        let mut guard = self.lock();
        if let Some(slot) = guard.entries.get_mut(key) {
            let placeholder: AnyArc = Arc::new(());
            let existing = std::mem::replace(&mut slot.value, placeholder);
            match Arc::downcast::<T>(existing) {
                Ok(mut typed) => {
                    f(Arc::make_mut(&mut typed));
                    slot.value = typed;
                }
                Err(orig) => {
                    slot.value = orig;
                }
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod prop_bridge {
    use super::*;

    pub(crate) const MEM_CACHE_MAX: usize = super::MEM_CACHE_MAX;

    pub(crate) fn clamp_expires(now_u64: u64, keep_ms: u64) -> (u64, i64) {
        super::clamp_expires(now_u64, keep_ms)
    }

    pub(crate) struct TestMemCache(MemCacheState);

    impl TestMemCache {
        pub(crate) fn new() -> Self {
            Self(MemCacheState::new())
        }
        pub(crate) fn insert(&mut self, key: &str, val: u64, expires_at: u64, now: u64) {
            self.0.insert(key, Arc::new(val), expires_at, now);
        }
        pub(crate) fn get(&mut self, key: &str, now: u64) -> Option<Arc<u64>> {
            self.0.get_typed::<u64>(key, now)
        }
        pub(crate) fn remove(&mut self, key: &str) {
            self.0.remove(key);
        }
        pub(crate) fn prune(&mut self, now: u64) {
            self.0.prune(now);
        }
        pub(crate) fn check_bijection(&self) -> Result<(), String> {
            if self.0.entries.len() != self.0.order.len() {
                return Err(format!(
                    "len mismatch: entries={} order={}",
                    self.0.entries.len(),
                    self.0.order.len()
                ));
            }
            if self.0.entries.len() > MEM_CACHE_MAX {
                return Err(format!("exceeded cap: {}", self.0.entries.len()));
            }
            let unique: std::collections::HashSet<&String> = self.0.order.iter().collect();
            if unique.len() != self.0.order.len() {
                return Err("duplicate keys in order queue".to_string());
            }
            for k in &self.0.order {
                if !self.0.entries.contains_key(k) {
                    return Err(format!("order key '{k}' missing from entries"));
                }
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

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
        assert!(cache.get_arc::<String>("old").is_none());
        assert_eq!(cache.get_arc::<String>("live").as_deref().map(String::as_str), Some("y"));
        // Second read hits L1 memory cache with the exact same typed Arc allocation.
        let a = cache.get_arc::<String>("live").unwrap();
        let b = cache.get_arc::<String>("live").unwrap();
        assert!(Arc::ptr_eq(&a, &b));
    }

    #[test]
    fn mem_cache_respects_bound_and_prunes_expired_entries() {
        let mut mem = MemCacheState::new();
        let now = 1_000_000u64;
        for i in 0..(MEM_CACHE_MAX + 32) {
            mem.insert(&format!("k{i}"), Arc::new("v".to_string()), now + 60_000, now);
        }
        assert!(mem.entries.len() <= MEM_CACHE_MAX);
        assert!(mem.order.len() <= MEM_CACHE_MAX);
        assert!(mem.get_typed::<String>("k0", now).is_none());
        assert_eq!(
            mem.get_typed::<String>(&format!("k{}", MEM_CACHE_MAX + 31), now)
                .as_deref()
                .map(String::as_str),
            Some("v")
        );
        mem.prune(now + 120_000);
        assert!(mem.entries.is_empty());
        assert!(mem.order.is_empty());
    }

    #[test]
    fn json_helpers_roundtrip_typed_l1_zero_reparse_and_remove() {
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

        // Positive TTL writes to both typed L1 mem and SQLite; hot L1 hits share the same Arc.
        cache.set_json("ytcfg:test", &sample, 60_000);
        let a = cache.get_arc::<SampleCfg>("ytcfg:test").unwrap();
        let b = cache.get_arc::<SampleCfg>("ytcfg:test").unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(*a, sample);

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

    #[test]
    fn large_ttl_clamps_to_i64_max_without_l1_l2_split_brain() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let cache = LookupCache::new(Arc::clone(&db));
        cache.set_json("ttl:i64max", &"alive".to_string(), i64::MAX as u64);
        cache.set_json("ttl:u64max", &"alive2".to_string(), u64::MAX);

        cache.prune().unwrap();
        // Both L1 and fresh L2 SQLite reader must agree that entries are live.
        assert_eq!(cache.get_json::<String>("ttl:i64max").as_deref(), Some("alive"));
        assert_eq!(cache.get_json::<String>("ttl:u64max").as_deref(), Some("alive2"));

        let cold = LookupCache::new(Arc::clone(&db));
        assert_eq!(cold.get_json::<String>("ttl:i64max").as_deref(), Some("alive"));
        assert_eq!(cold.get_json::<String>("ttl:u64max").as_deref(), Some("alive2"));
    }

    #[tokio::test]
    async fn session_cache_rejects_stale_session_and_preserves_newer_in_flight() {
        let cache = Arc::new(SessionCache::<Arc<String>>::new(Duration::from_secs(60), 16));
        let started_a = Arc::new(tokio::sync::Notify::new());
        let release_a = Arc::new(tokio::sync::Notify::new());

        // Leader A starts under session 1.
        let c_a = Arc::clone(&cache);
        let sa = Arc::clone(&started_a);
        let ra = Arc::clone(&release_a);
        let leader_a = tokio::spawn(async move {
            c_a.get_or_load(1, "home", || async move {
                sa.notify_one();
                ra.notified().await;
                Ok((Arc::new("account_A".to_string()), true))
            })
            .await
            .unwrap()
        });
        started_a.notified().await;

        // Account switches to session 2 and populates Account B's data.
        let b_val = cache
            .get_or_load(2, "home", || async {
                Ok((Arc::new("account_B".to_string()), true))
            })
            .await
            .unwrap();
        assert_eq!(b_val.as_str(), "account_B");

        // Stale Leader A finishes after session 2: must NOT regress session_id or overwrite Account B.
        release_a.notify_one();
        let a_val = leader_a.await.unwrap();
        assert_eq!(a_val.as_str(), "account_A");

        // Session 2 entry must still be intact.
        let read_b = cache
            .get_or_load(2, "home", || async {
                panic!("account B cache entry must not have been wiped by stale session 1");
            })
            .await
            .unwrap();
        assert_eq!(read_b.as_str(), "account_B");

        // Stale session 1 entering after session 2 must bypass without wiping session 2.
        let stale_bypass = cache
            .get_or_load(1, "home", || async {
                Ok((Arc::new("stale_bypass".to_string()), true))
            })
            .await
            .unwrap();
        assert_eq!(stale_bypass.as_str(), "stale_bypass");
        assert_eq!(cache.lock().session_id, 2);

        // Stale leader Drop must NEVER remove a newer leader's active in_flight entry.
        let started_old = Arc::new(tokio::sync::Notify::new());
        let release_old = Arc::new(tokio::sync::Notify::new());
        let c_old = Arc::clone(&cache);
        let so = Arc::clone(&started_old);
        let ro = Arc::clone(&release_old);
        let old_leader = tokio::spawn(async move {
            c_old
                .get_or_load(2, "k", || async move {
                    so.notify_one();
                    ro.notified().await;
                    Ok((Arc::new("old".to_string()), true))
                })
                .await
                .unwrap()
        });
        started_old.notified().await;

        // Clear cache (bumps clear_gen, drains in_flight), then start a new leader on same key & session 2.
        cache.clear();
        let started_new = Arc::new(tokio::sync::Notify::new());
        let release_new = Arc::new(tokio::sync::Notify::new());
        let c_new = Arc::clone(&cache);
        let sn = Arc::clone(&started_new);
        let rn = Arc::clone(&release_new);
        let new_leader = tokio::spawn(async move {
            c_new
                .get_or_load(2, "k", || async move {
                    sn.notify_one();
                    rn.notified().await;
                    Ok((Arc::new("new".to_string()), true))
                })
                .await
                .unwrap()
        });
        started_new.notified().await;

        // Old leader finishes & drops its guard -> new leader's in_flight MUST still be present.
        release_old.notify_one();
        let _ = old_leader.await.unwrap();
        assert!(
            cache.lock().in_flight.contains_key("k"),
            "old leader Drop must not delete new leader's in_flight entry"
        );

        release_new.notify_one();
        assert_eq!(new_leader.await.unwrap().as_str(), "new");
    }
}
