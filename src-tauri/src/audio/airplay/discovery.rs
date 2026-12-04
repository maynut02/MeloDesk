use crate::audio::{lock_unpoison, wait_timeout_unpoison};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_DISCOVERY_ENTRIES: usize = 256;
const MAX_CONCURRENT_RESOLVERS: usize = 4;
const MIN_MDNS_TTL_SECS: u32 = 1;
const MAX_MDNS_TTL_SECS: u32 = 3600;

#[inline]
fn clamp_mdns_ttl(ttl: u32) -> u32 {
    ttl.clamp(MIN_MDNS_TTL_SECS, MAX_MDNS_TTL_SECS)
}

#[inline]
fn is_allowed_mdns_ip(addr: IpAddr) -> bool {
    match addr {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
        IpAddr::V6(_) => false,
    }
}

#[inline]
fn insert_bounded<K: Eq + std::hash::Hash, V>(
    map: &mut HashMap<K, V>,
    key: K,
    value: V,
    max_entries: usize,
) -> bool {
    if map.contains_key(&key) || map.len() < max_entries {
        map.insert(key, value);
        true
    } else {
        false
    }
}

#[cfg(windows)]
struct ResolverSlotGuard {
    active: Arc<AtomicUsize>,
}

#[cfg(windows)]
impl ResolverSlotGuard {
    fn try_acquire(active: &Arc<AtomicUsize>) -> Option<Self> {
        let mut cur = active.load(Ordering::Acquire);
        loop {
            if cur >= MAX_CONCURRENT_RESOLVERS {
                return None;
            }
            match active.compare_exchange_weak(
                cur,
                cur + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Some(Self {
                        active: Arc::clone(active),
                    });
                }
                Err(actual) => cur = actual,
            }
        }
    }
}

#[cfg(windows)]
impl Drop for ResolverSlotGuard {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum AirPlayDeviceKind {
    HomepodMini,
    Homepod,
    AppleTv,
    Tv,
    Soundbar,
    Mac,
    Iphone,
    Ipad,
    #[default]
    Speaker,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredSpeaker {
    pub id: String,
    pub name: String,
    pub address: IpAddr,
    pub port: u16,
    pub model: Option<String>,
    pub device_kind: AirPlayDeviceKind,
}

#[derive(Debug, Clone)]
struct BrowseRecord {
    name: String,
    record_type: u16,
    ttl: u32,
    target: Option<String>,
    port: u16,
    address: Option<IpAddr>,
    model: Option<String>,
}

struct DiscoveryInner {
    services: HashMap<String, (BrowseRecord, Instant)>,
    addresses: HashMap<String, (IpAddr, Instant)>,
    models: HashMap<String, (String, Instant)>,
    resolving: HashSet<String>,
    last_resolved_at: HashMap<String, Instant>,
    cached_speakers: Vec<DiscoveredSpeaker>,
    cached_next_expiry: Option<Instant>,
    cache_dirty: bool,
    disposed: bool,
    on_changed: Arc<dyn Fn() + Send + Sync>,
    #[cfg(windows)]
    active_resolvers: Arc<AtomicUsize>,
    #[cfg(windows)]
    browsing: Vec<NativeBrowseHandle>,
}

pub struct AirPlayDiscovery {
    inner: Arc<Mutex<DiscoveryInner>>,
}

impl AirPlayDiscovery {
    pub fn new(on_changed: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(DiscoveryInner {
                services: HashMap::new(),
                addresses: HashMap::new(),
                models: HashMap::new(),
                resolving: HashSet::new(),
                last_resolved_at: HashMap::new(),
                cached_speakers: Vec::new(),
                cached_next_expiry: None,
                cache_dirty: false,
                disposed: false,
                on_changed,
                #[cfg(windows)]
                active_resolvers: Arc::new(AtomicUsize::new(0)),
                #[cfg(windows)]
                browsing: Vec::new(),
            })),
        }
    }

    pub fn refresh(&self) {
        #[cfg(windows)]
        {
            let old_handles = {
                let mut guard = lock_unpoison(&self.inner);
                if guard.disposed {
                    return;
                }
                guard.last_resolved_at.clear();
                std::mem::take(&mut guard.browsing)
            };
            drop(old_handles);

            let mut next = Vec::with_capacity(2);
            for service in ["_airplay._tcp.local", "_raop._tcp.local"] {
                let inner = Arc::clone(&self.inner);
                match start_native_browse(service, move |records| {
                    handle_browse_records(&inner, records);
                }) {
                    Ok(handle) => next.push(handle),
                    Err(err) => log::warn!("AirPlay DNS-SD browse failed for {service}: {err}"),
                }
            }
            let (cb, displaced) = {
                let mut guard = lock_unpoison(&self.inner);
                if guard.disposed {
                    (None, next)
                } else {
                    let displaced = std::mem::replace(&mut guard.browsing, next);
                    (Some(Arc::clone(&guard.on_changed)), displaced)
                }
            };
            // Drop any displaced (or disposed-race) Win32 browse handles AFTER releasing DiscoveryInner.
            drop(displaced);
            if let Some(cb) = cb {
                cb();
            }
        }
    }

    pub fn speakers(&self) -> Vec<DiscoveredSpeaker> {
        let mut guard = lock_unpoison(&self.inner);
        let now = Instant::now();
        if !guard.cache_dirty
            && guard
                .cached_next_expiry
                .is_none_or(|exp| exp > now)
        {
            return guard.cached_speakers.clone();
        }
        let (out, next_exp) = compute_speakers(&guard, now);
        guard.cached_speakers = out.clone();
        guard.cached_next_expiry = next_exp;
        guard.cache_dirty = false;
        out
    }

    pub fn find_by_id(&self, id: &str) -> Option<DiscoveredSpeaker> {
        self.speakers()
            .into_iter()
            .find(|s| s.id.eq_ignore_ascii_case(id))
    }

    pub fn shutdown(&self) {
        #[cfg(windows)]
        let handles;
        {
            let mut guard = lock_unpoison(&self.inner);
            guard.disposed = true;
            guard.services.clear();
            guard.addresses.clear();
            guard.models.clear();
            guard.resolving.clear();
            guard.last_resolved_at.clear();
            guard.cached_speakers.clear();
            guard.cached_next_expiry = None;
            guard.cache_dirty = false;
            #[cfg(windows)]
            {
                handles = std::mem::take(&mut guard.browsing);
            }
        }
        #[cfg(windows)]
        drop(handles);
    }
}

fn compute_speakers(
    inner: &DiscoveryInner,
    now: Instant,
) -> (Vec<DiscoveredSpeaker>, Option<Instant>) {
    let mut next_expiry: Option<Instant> = None;
    let mut track_exp = |exp: Instant| {
        if exp > now {
            next_expiry = Some(match next_expiry {
                Some(cur) => cur.min(exp),
                None => exp,
            });
        }
    };

    let mut entries: Vec<&BrowseRecord> = Vec::with_capacity(inner.services.len());
    for (rec, exp) in inner.services.values() {
        if *exp > now {
            track_exp(*exp);
            entries.push(rec);
        }
    }
    for (_, exp) in inner.addresses.values() {
        track_exp(*exp);
    }
    for (_, exp) in inner.models.values() {
        track_exp(*exp);
    }

    // Prefer `_airplay._tcp` over `_raop._tcp` when both advertise the same device.
    entries.sort_by_cached_key(|rec| {
        let lower = rec.name.to_ascii_lowercase();
        let priority = if lower.contains("._airplay.") { 0u8 } else { 1u8 };
        (priority, lower)
    });

    // Resolve the best available model per target host, preferring `_airplay._tcp`'s
    // `model` and falling back to `_raop._tcp`'s `am` for the same target host.
    let mut target_models: HashMap<String, String> = HashMap::with_capacity(entries.len());
    for rec in &entries {
        let Some(ref target) = rec.target else {
            continue;
        };
        let target_key = normalize_dns_key(target);
        if target_models.contains_key(&target_key) {
            continue;
        }
        if let Some(model) = resolve_record_model(&inner.models, rec, now) {
            target_models.insert(target_key, model);
        }
    }

    let mut seen_ids = HashSet::with_capacity(entries.len());
    let mut out = Vec::with_capacity(entries.len());
    for rec in entries {
        let Some(ref target) = rec.target else {
            continue;
        };
        let target_key = normalize_dns_key(target);
        let Some((addr, exp)) = inner.addresses.get(&target_key) else {
            continue;
        };
        if *exp <= now || rec.port == 0 {
            continue;
        }
        if !seen_ids.insert(target_key.clone()) {
            continue;
        }
        let id = target.trim_end_matches('.').to_string();
        let name = parse_instance_name(&rec.name);
        let model = target_models.get(&target_key).cloned();
        let device_kind = classify_device_kind(model.as_deref(), &name);
        out.push(DiscoveredSpeaker {
            id,
            name,
            address: *addr,
            port: rec.port,
            model,
            device_kind,
        });
    }
    out.sort_by_cached_key(|a| a.name.to_lowercase());
    (out, next_expiry)
}

impl Drop for AirPlayDiscovery {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn normalize_dns_key(name: &str) -> String {
    name.trim_end_matches('.').to_ascii_lowercase()
}

fn resolve_record_model(
    models: &HashMap<String, (String, Instant)>,
    rec: &BrowseRecord,
    now: Instant,
) -> Option<String> {
    let key = normalize_dns_key(&rec.name);
    models
        .get(&key)
        .filter(|(_, exp)| *exp > now)
        .map(|(m, _)| m.clone())
        .or_else(|| rec.model.clone())
}

#[cfg(test)]
fn extract_model_from_kv_pairs<'a>(
    pairs: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Option<String> {
    let mut am_fallback: Option<String> = None;
    for (raw_key, raw_val) in pairs {
        let key = raw_key.trim();
        let val = raw_val.trim();
        if val.is_empty() {
            continue;
        }
        if key.eq_ignore_ascii_case("model") {
            return Some(val.to_string());
        }
        if key.eq_ignore_ascii_case("am") && am_fallback.is_none() {
            am_fallback = Some(val.to_string());
        }
    }
    am_fallback
}

#[cfg(test)]
fn extract_model_from_txt_entries<S: AsRef<str>>(entries: &[S]) -> Option<String> {
    extract_model_from_kv_pairs(
        entries
            .iter()
            .filter_map(|entry| entry.as_ref().split_once('=')),
    )
}

fn ascii_tokens_with_hyphens(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .filter(|t| !t.is_empty())
}

fn ascii_tokens(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
}

fn starts_with_prefix_and_digit(token: &str, prefix: &str) -> bool {
    token
        .strip_prefix(prefix)
        .and_then(|rest| rest.as_bytes().first())
        .is_some_and(u8::is_ascii_digit)
}

fn is_tv_token(token: &str) -> bool {
    token == "tv"
        || starts_with_prefix_and_digit(token, "tv")
        || matches!(
            token,
            "lgtv"
                | "smarttv"
                | "webostv"
                | "rokutv"
                | "googletv"
                | "androidtv"
                | "firetv"
                | "samsungtv"
                | "sonytv"
                | "oledtv"
                | "qledtv"
                | "hdtv"
                | "uhdtv"
                | "iptv"
        )
}

fn classify_from_model(model: &str) -> Option<AirPlayDeviceKind> {
    let raw = model.trim();
    if raw.is_empty() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();

    // 1. Apple official AirPlay hardware identifiers.
    if lower.starts_with("audioaccessory5,")
        || lower == "audioaccessory5"
        || lower.contains("homepod mini")
        || lower.contains("homepodmini")
    {
        return Some(AirPlayDeviceKind::HomepodMini);
    }
    if lower.starts_with("audioaccessory") || lower.contains("homepod") {
        return Some(AirPlayDeviceKind::Homepod);
    }
    if lower.starts_with("appletv") || lower.contains("apple tv") {
        return Some(AirPlayDeviceKind::AppleTv);
    }
    if lower.starts_with("iphone") {
        return Some(AirPlayDeviceKind::Iphone);
    }
    if lower.starts_with("ipad") {
        return Some(AirPlayDeviceKind::Ipad);
    }
    if lower.starts_with("macbook")
        || lower.starts_with("macmini")
        || lower.starts_with("macpro")
        || lower.starts_with("macstudio")
        || lower.starts_with("imac")
        || lower.starts_with("virtualmac")
        || starts_with_prefix_and_digit(&lower, "mac")
        || lower == "mac"
        || lower.starts_with("mac ")
    {
        return Some(AirPlayDeviceKind::Mac);
    }

    // Explicit TV display / series markers (also disambiguates e.g. Samsung S95C OLED vs LG S95QR).
    let has_explicit_tv_marker = lower.contains("qled")
        || lower.contains("oled")
        || lower.contains("qned")
        || lower.contains("nanocell")
        || lower.contains("webos")
        || lower.contains("the frame")
        || lower.contains("crystal uhd")
        || lower.contains("bravia")
        || lower.contains("lg tv")
        || lower.contains("roku tv")
        || lower.contains("panasonic tv")
        || lower.contains("philips tv")
        || lower.contains("ls03")
        || ascii_tokens_with_hyphens(&lower).any(|t| {
            t.starts_with("xr-")
                || t.starts_with("kd-")
                || t.starts_with("xbr-")
                || starts_with_prefix_and_digit(t, "xbr")
                || starts_with_prefix_and_digit(t, "qn")
                || starts_with_prefix_and_digit(t, "un")
                || starts_with_prefix_and_digit(t, "qa")
                || starts_with_prefix_and_digit(t, "ua")
                || starts_with_prefix_and_digit(t, "qe")
        })
        || ascii_tokens(&lower).any(is_tv_token);

    // 2. Soundbars (checked before generic TV brand tokens such as Vizio/Hisense/TCL).
    let is_soundbar = lower.contains("soundbar")
        || lower.contains("sound bar")
        || lower.contains("playbar")
        || lower.contains("playbase")
        || lower.contains("streambar")
        || ascii_tokens_with_hyphens(&lower).any(|t| {
            t.starts_with("ht-a")
                || t.starts_with("ht-s")
                || t.starts_with("hw-q")
                || t.starts_with("hw-s")
                || starts_with_prefix_and_digit(t, "hta")
                || starts_with_prefix_and_digit(t, "hts")
                || starts_with_prefix_and_digit(t, "hwq")
                || starts_with_prefix_and_digit(t, "hws")
                || starts_with_prefix_and_digit(t, "sn")
                || starts_with_prefix_and_digit(t, "sp")
                || (!has_explicit_tv_marker && t.starts_with("s95"))
        })
        || ascii_tokens(&lower).any(|t| matches!(t, "beam" | "arc" | "ray" | "bar"));

    if is_soundbar {
        return Some(AirPlayDeviceKind::Soundbar);
    }

    // 3. TVs (explicit display/model markers or major AirPlay 2 TV brands).
    if has_explicit_tv_marker
        || ascii_tokens(&lower).any(|t| matches!(t, "vizio" | "hisense" | "tcl"))
    {
        return Some(AirPlayDeviceKind::Tv);
    }

    None
}

fn classify_from_name(name: &str) -> AirPlayDeviceKind {
    let lower = name.trim().to_lowercase();
    if lower.is_empty() {
        return AirPlayDeviceKind::Speaker;
    }

    if lower.contains("homepod mini")
        || lower.contains("homepodmini")
        || lower.contains("홈팟 미니")
        || lower.contains("홈팟미니")
    {
        return AirPlayDeviceKind::HomepodMini;
    }
    if lower.contains("homepod") || lower.contains("홈팟") {
        return AirPlayDeviceKind::Homepod;
    }
    if lower.contains("apple tv")
        || lower.contains("appletv")
        || lower.contains("애플 tv")
        || lower.contains("애플tv")
        || lower.contains("애플 티비")
        || lower.contains("애플티비")
    {
        return AirPlayDeviceKind::AppleTv;
    }
    if lower.contains("soundbar")
        || lower.contains("sound bar")
        || lower.contains("사운드바")
        || lower.contains("사운드 바")
    {
        return AirPlayDeviceKind::Soundbar;
    }
    if lower.contains("티비")
        || lower.contains("텔레비전")
        || lower.contains("oled")
        || lower.contains("qled")
        || lower.contains("bravia")
        || ascii_tokens(&lower).any(is_tv_token)
    {
        return AirPlayDeviceKind::Tv;
    }
    if lower.contains("macbook")
        || lower.contains("imac")
        || lower.contains("mac mini")
        || lower.contains("mac studio")
        || lower.contains("mac pro")
        || lower.contains("맥북")
        || lower.contains("아이맥")
    {
        return AirPlayDeviceKind::Mac;
    }
    if lower.contains("iphone") || lower.contains("아이폰") {
        return AirPlayDeviceKind::Iphone;
    }
    if lower.contains("ipad") || lower.contains("아이패드") {
        return AirPlayDeviceKind::Ipad;
    }

    AirPlayDeviceKind::Speaker
}

fn classify_device_kind(model: Option<&str>, name: &str) -> AirPlayDeviceKind {
    if let Some(m) = model {
        if let Some(kind) = classify_from_model(m) {
            return kind;
        }
    }
    classify_from_name(name)
}

fn parse_instance_name(instance: &str) -> String {
    let base = match instance.find("._") {
        Some(idx) => &instance[..idx],
        None => instance,
    };
    let clean = match base.find('@') {
        Some(at) => &base[at + 1..],
        None => base,
    };
    clean.trim().to_string()
}

fn is_airplay_service_key(normalized_key: &str) -> bool {
    normalized_key.ends_with("._airplay._tcp.local")
        || normalized_key.ends_with("._raop._tcp.local")
}

#[cfg(windows)]
impl DiscoveryInner {
    fn recompute_cache(&mut self, now: Instant) -> Option<Arc<dyn Fn() + Send + Sync>> {
        let (next_speakers, next_exp) = compute_speakers(self, now);
        let changed = next_speakers != self.cached_speakers;
        self.cached_speakers = next_speakers;
        self.cached_next_expiry = next_exp;
        self.cache_dirty = false;
        changed.then(|| Arc::clone(&self.on_changed))
    }
}

#[cfg(windows)]
fn handle_browse_records(inner: &Arc<Mutex<DiscoveryInner>>, records: Vec<BrowseRecord>) {
    const RESOLVE_FRESH_MARGIN: Duration = Duration::from_secs(30);
    let mut to_resolve: Vec<(String, String, u32, ResolverSlotGuard)> = Vec::new();
    let cb = {
        let mut guard = lock_unpoison(inner);
        if guard.disposed {
            return;
        }
        let active_resolvers = Arc::clone(&guard.active_resolvers);
        let now = Instant::now();
        guard.services.retain(|_, (_, exp)| *exp > now);
        guard.addresses.retain(|_, (_, exp)| *exp > now);
        guard.models.retain(|_, (_, exp)| *exp > now);
        guard
            .last_resolved_at
            .retain(|_, at| now.saturating_duration_since(*at) < Duration::from_secs(120));
        for mut rec in records {
            let ttl = clamp_mdns_ttl(rec.ttl);
            rec.ttl = ttl;
            let exp = now + Duration::from_secs(ttl as u64);
            match rec.record_type {
                1 => {
                    if let Some(addr) = rec.address.filter(|&ip| is_allowed_mdns_ip(ip)) {
                        insert_bounded(
                            &mut guard.addresses,
                            normalize_dns_key(&rec.name),
                            (addr, exp),
                            MAX_DISCOVERY_ENTRIES,
                        );
                    }
                }
                33 => {
                    let key = normalize_dns_key(&rec.name);
                    if is_airplay_service_key(&key) {
                        insert_bounded(&mut guard.services, key, (rec, exp), MAX_DISCOVERY_ENTRIES);
                    }
                }
                16 => {
                    if let Some(model) = rec.model {
                        let key = normalize_dns_key(&rec.name);
                        if is_airplay_service_key(&key) {
                            insert_bounded(
                                &mut guard.models,
                                key,
                                (model, exp),
                                MAX_DISCOVERY_ENTRIES,
                            );
                        }
                    }
                }
                12 => {
                    if let Some(target) = rec.target {
                        let key = normalize_dns_key(&target);
                        if is_airplay_service_key(&key) {
                            // Skip spawning a DNS-SD resolve OS thread when we already hold fresh
                            // SRV + A + model records for this instance or recently resolved it.
                            let recently_resolved = guard
                                .last_resolved_at
                                .get(&key)
                                .is_some_and(|at| now.saturating_duration_since(*at) < RESOLVE_FRESH_MARGIN);
                            let already_complete = guard.services.get(&key).is_some_and(|(s, s_exp)| {
                                *s_exp > now + RESOLVE_FRESH_MARGIN
                                    && s.port > 0
                                    && s.target.as_deref().is_some_and(|host| {
                                        let host_key = normalize_dns_key(host);
                                        guard
                                            .addresses
                                            .get(&host_key)
                                            .is_some_and(|(_, a_exp)| *a_exp > now + RESOLVE_FRESH_MARGIN)
                                    })
                                    && (guard
                                        .models
                                        .get(&key)
                                        .is_some_and(|(_, m_exp)| *m_exp > now + RESOLVE_FRESH_MARGIN)
                                        || s.model.is_some())
                            });
                            if !recently_resolved
                                && !already_complete
                                && guard.resolving.len() < MAX_DISCOVERY_ENTRIES
                                && !guard.resolving.contains(&key)
                            {
                                if let Some(slot_guard) =
                                    ResolverSlotGuard::try_acquire(&active_resolvers)
                                {
                                    guard.resolving.insert(key.clone());
                                    to_resolve.push((key, target, ttl, slot_guard));
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        guard.recompute_cache(now)
    };

    for (instance_key, instance, ttl, slot_guard) in to_resolve {
        let inner_c = Arc::clone(inner);
        let key_for_thread = instance_key.clone();
        let spawn_res = std::thread::Builder::new()
            .name("ytm-dnssd-resolve".to_string())
            .spawn(move || {
                let _slot = slot_guard;
                let resolved = resolve_native_instance(&instance, ttl);
                let cb_res = {
                    let mut guard = lock_unpoison(&inner_c);
                    guard.resolving.remove(&key_for_thread);
                    let now = Instant::now();
                    insert_bounded(
                        &mut guard.last_resolved_at,
                        key_for_thread.clone(),
                        now,
                        MAX_DISCOVERY_ENTRIES,
                    );
                    if guard.disposed {
                        None
                    } else if let Some(mut rec) = resolved {
                        let clamped_ttl = clamp_mdns_ttl(rec.ttl);
                        rec.ttl = clamped_ttl;
                        let exp = now + Duration::from_secs(clamped_ttl as u64);
                        if let Some(ref model) = rec.model {
                            insert_bounded(
                                &mut guard.models,
                                key_for_thread.clone(),
                                (model.clone(), exp),
                                MAX_DISCOVERY_ENTRIES,
                            );
                        }
                        if let (Some(addr), Some(target)) = (
                            rec.address.filter(|&ip| is_allowed_mdns_ip(ip)),
                            rec.target.clone(),
                        ) {
                            rec.name = instance.clone();
                            insert_bounded(
                                &mut guard.services,
                                key_for_thread,
                                (rec, exp),
                                MAX_DISCOVERY_ENTRIES,
                            );
                            insert_bounded(
                                &mut guard.addresses,
                                normalize_dns_key(&target),
                                (addr, exp),
                                MAX_DISCOVERY_ENTRIES,
                            );
                        }
                        guard.recompute_cache(now)
                    } else {
                        None
                    }
                };
                if let Some(cb) = cb_res {
                    cb();
                }
            });
        if spawn_res.is_err() {
            let mut guard = lock_unpoison(inner);
            guard.resolving.remove(&instance_key);
        }
    }

    if let Some(cb) = cb {
        cb();
    }
}

#[cfg(windows)]
pub(super) mod win_dnssd {
    use super::*;
    use std::cell::UnsafeCell;
    use std::ffi::c_void;
    use std::mem::{offset_of, size_of};
    use std::sync::atomic::AtomicBool;
    use std::sync::Condvar;

    pub(in super::super) const DNS_REQUEST_PENDING: u32 = 9506;
    pub(in super::super) const DNS_QUERY_REQUEST_VERSION1: u32 = 1;
    const DNS_FREE_RECORD_LIST: i32 = 1;
    const MAX_TXT_PROPERTIES: usize = 256;
    const MAX_DNS_RECORD_NODES: usize = 256;
    const MAX_WIDE_LEN: usize = 4096;

    /// Heap-owned Win32 `dnsapi` async callback synchronization primitive shared by
    /// `discovery.rs` (`DnsServiceResolve`) and `dacp.rs` (`DnsServiceRegister`/`DeRegister`).
    pub(in super::super) struct CallbackWait<T> {
        _owned_name: Vec<u16>,
        cancel: UnsafeCell<usize>,
        result: Mutex<Option<T>>,
        cv: Condvar,
    }

    // SAFETY: `cancel` is accessed only on the initiating/cancelling thread via Win32 `dnsapi`
    // calls while `Arc<CallbackWait<T>>` keeps both `cancel` and `_owned_name` alive on the heap
    // until both caller and Win32 callback finish.
    unsafe impl<T: Send> Sync for CallbackWait<T> {}

    impl<T> CallbackWait<T> {
        pub(in super::super) fn new() -> Arc<Self> {
            Self::with_name(Vec::new())
        }

        pub(in super::super) fn with_name(name: Vec<u16>) -> Arc<Self> {
            Arc::new(Self {
                _owned_name: name,
                cancel: UnsafeCell::new(0),
                result: Mutex::new(None),
                cv: Condvar::new(),
            })
        }

        pub(in super::super) fn name_ptr(&self) -> *const u16 {
            self._owned_name.as_ptr()
        }

        pub(in super::super) fn cancel_ptr(&self) -> *mut usize {
            self.cancel.get()
        }

        pub(in super::super) fn complete(&self, value: T) {
            let mut guard = lock_unpoison(&self.result);
            *guard = Some(value);
            self.cv.notify_all();
        }

        pub(in super::super) fn wait_timeout(&self, timeout: Duration) -> Option<T> {
            let mut guard = lock_unpoison(&self.result);
            let deadline = Instant::now() + timeout;
            while guard.is_none() {
                let rem = deadline.checked_duration_since(Instant::now())?;
                let (next, _) = wait_timeout_unpoison(&self.cv, guard, rem);
                guard = next;
            }
            guard.take()
        }
    }

    #[repr(C)]
    struct DnsServiceBrowseRequest {
        version: u32,
        interface_index: u32,
        query_name: *const u16,
        callback: extern "system" fn(u32, *mut c_void, *mut DnsRecordHeader),
        query_context: *mut c_void,
    }

    #[repr(C)]
    pub(super) struct DnsRecordHeader {
        pub(super) next: *mut DnsRecordHeader,
        pub(super) name: *mut u16,
        pub(super) record_type: u16,
        pub(super) data_length: u16,
        pub(super) flags: u32,
        pub(super) ttl: u32,
        pub(super) reserved: u32,
    }

    #[repr(C)]
    pub(super) struct DnsTxtDataW {
        pub(super) string_count: u32,
        pub(super) string_array: [*mut u16; 1],
    }

    #[repr(C)]
    struct DnsServiceResolveRequest {
        version: u32,
        interface_index: u32,
        query_name: *const u16,
        callback: extern "system" fn(u32, *mut c_void, *mut DnsServiceInstance),
        query_context: *mut c_void,
    }

    #[repr(C)]
    pub(in super::super) struct DnsServiceInstance {
        pub(in super::super) instance_name: *mut u16,
        pub(in super::super) host_name: *mut u16,
        pub(in super::super) ip4_address: *mut u32,
        pub(in super::super) ip6_address: *mut c_void,
        pub(in super::super) port: u16,
        pub(in super::super) priority: u16,
        pub(in super::super) weight: u16,
        pub(in super::super) property_count: u32,
        pub(in super::super) keys: *mut *mut u16,
        pub(in super::super) values: *mut *mut u16,
        pub(in super::super) interface_index: u32,
    }

    #[link(name = "dnsapi")]
    extern "system" {
        fn DnsServiceBrowse(request: *const DnsServiceBrowseRequest, cancel: *mut usize) -> u32;
        fn DnsServiceBrowseCancel(cancel: *mut usize) -> u32;
        fn DnsRecordListFree(records: *mut DnsRecordHeader, free_type: i32);
        fn DnsServiceResolve(request: *const DnsServiceResolveRequest, cancel: *mut usize) -> u32;
        fn DnsServiceResolveCancel(cancel: *mut usize) -> u32;
        pub(in super::super) fn DnsServiceFreeInstance(instance: *mut DnsServiceInstance);
    }

    pub(super) use super::super::to_wide;

    unsafe fn wide_slice<'a>(ptr: *const u16) -> &'a [u16] {
        if ptr.is_null() {
            return &[];
        }
        let mut len = 0usize;
        while len < MAX_WIDE_LEN && *ptr.add(len) != 0 {
            len += 1;
        }
        std::slice::from_raw_parts(ptr, len)
    }

    unsafe fn from_wide(ptr: *const u16) -> String {
        let slice = wide_slice(ptr);
        if slice.is_empty() {
            String::new()
        } else {
            String::from_utf16_lossy(slice)
        }
    }

    #[inline]
    fn wide_trim(mut s: &[u16]) -> &[u16] {
        while let Some(&first) = s.first() {
            if first <= 0x20 {
                s = &s[1..];
            } else {
                break;
            }
        }
        while let Some(&last) = s.last() {
            if last <= 0x20 {
                s = &s[..s.len() - 1];
            } else {
                break;
            }
        }
        s
    }

    #[inline]
    fn wide_eq_ascii_ignore_case(s: &[u16], ascii: &[u8]) -> bool {
        if s.len() != ascii.len() {
            return false;
        }
        s.iter()
            .zip(ascii)
            .all(|(&w, &a)| w <= 0x7F && (w as u8).eq_ignore_ascii_case(&a))
    }

    #[inline]
    fn split_wide_kv(slice: &[u16]) -> Option<(&[u16], &[u16])> {
        let eq = slice.iter().position(|&c| c == b'=' as u16)?;
        Some((wide_trim(&slice[..eq]), wide_trim(&slice[eq + 1..])))
    }

    #[inline]
    fn match_model_kv<'a>(
        key: &[u16],
        val: &'a [u16],
        am_fallback: &mut Option<&'a [u16]>,
    ) -> Option<String> {
        if val.is_empty() {
            return None;
        }
        if wide_eq_ascii_ignore_case(key, b"model") {
            return Some(String::from_utf16_lossy(val));
        }
        if am_fallback.is_none() && wide_eq_ascii_ignore_case(key, b"am") {
            *am_fallback = Some(val);
        }
        None
    }

    /// Scans UTF-16 DNS-SD TXT entries in-place without allocating intermediate Strings,
    /// allocating at most ONE `String` for the matched `model` (preferred) or `am` value.
    /// Validates `data_len` (`DNS_RECORDW.wDataLength`) before reading `string_count` or
    /// dereferencing any `pStringArray` pointer slots.
    pub(super) unsafe fn extract_model_from_txt_data(
        data: *const u8,
        data_len: usize,
    ) -> Option<String> {
        if data.is_null() || data_len < size_of::<u32>() {
            return None;
        }
        let txt = data.cast::<DnsTxtDataW>();
        let raw_count = std::ptr::addr_of!((*txt).string_count).read_unaligned() as usize;
        if raw_count == 0 {
            return None;
        }
        let arr_offset = offset_of!(DnsTxtDataW, string_array);
        let needed = raw_count
            .checked_mul(size_of::<*const u16>())
            .and_then(|bytes| arr_offset.checked_add(bytes))?;
        if data_len < needed {
            return None;
        }
        let count = raw_count.min(MAX_TXT_PROPERTIES);
        let strings_base = data.add(arr_offset).cast::<*const u16>();
        let mut am_fallback: Option<&[u16]> = None;
        for i in 0..count {
            let slice = wide_slice(strings_base.add(i).read_unaligned());
            if let Some((key, val)) = split_wide_kv(slice) {
                if let Some(m) = match_model_kv(key, val, &mut am_fallback) {
                    return Some(m);
                }
            }
        }
        am_fallback.map(String::from_utf16_lossy)
    }

    /// Scans UTF-16 `DNS_SERVICE_INSTANCE` key/value arrays in-place without allocating
    /// a Vec of Strings, allocating at most ONE `String` for the matched `model`/`am` value.
    pub(super) unsafe fn extract_model_from_instance_props(
        inst: &DnsServiceInstance,
    ) -> Option<String> {
        if inst.property_count == 0 || inst.keys.is_null() {
            return None;
        }
        let count = (inst.property_count as usize).min(MAX_TXT_PROPERTIES);
        let mut am_fallback: Option<&[u16]> = None;
        for i in 0..count {
            let key_ptr = *inst.keys.add(i);
            if key_ptr.is_null() {
                continue;
            }
            let raw_key = wide_slice(key_ptr);
            let raw_val = if inst.values.is_null() {
                &[][..]
            } else {
                wide_slice(*inst.values.add(i))
            };
            let pair = if raw_val.is_empty() {
                split_wide_kv(raw_key)
            } else {
                Some((wide_trim(raw_key), wide_trim(raw_val)))
            };
            if let Some((key, val)) = pair {
                if let Some(m) = match_model_kv(key, val, &mut am_fallback) {
                    return Some(m);
                }
            }
        }
        am_fallback.map(String::from_utf16_lossy)
    }

    pub(super) struct BrowseLifecycle {
        active_callbacks: usize,
        terminal_seen: bool,
        handle_dropped: bool,
        win32_ref_released: bool,
    }

    pub(super) struct BrowseCtx {
        _name: Vec<u16>,
        cancel: UnsafeCell<usize>,
        cancelled: AtomicBool,
        lifecycle: Mutex<BrowseLifecycle>,
        lifecycle_cv: Condvar,
        on_records: Box<dyn Fn(Vec<BrowseRecord>) + Send + Sync>,
    }

    // SAFETY: `cancel` is initialized by `DnsServiceBrowse` before `NativeBrowseHandle` is exposed
    // and passed at most once to `DnsServiceBrowseCancel` serialized by `cancelled.swap(true)`.
    // All remaining fields are `Send + Sync`.
    unsafe impl Sync for BrowseCtx {}

    #[cfg(test)]
    impl BrowseCtx {
        pub(super) fn new_for_test() -> Self {
            Self {
                _name: Vec::new(),
                cancel: UnsafeCell::new(0),
                cancelled: AtomicBool::new(false),
                lifecycle: Mutex::new(BrowseLifecycle {
                    active_callbacks: 0,
                    terminal_seen: false,
                    handle_dropped: false,
                    win32_ref_released: false,
                }),
                lifecycle_cv: Condvar::new(),
                on_records: Box::new(|_| {}),
            }
        }
    }

    pub(super) struct ActiveBrowseCallbackGuard {
        pub(super) ctx: Arc<BrowseCtx>,
    }

    impl Drop for ActiveBrowseCallbackGuard {
        fn drop(&mut self) {
            let release_win32 = {
                let mut lc = lock_unpoison(&self.ctx.lifecycle);
                lc.active_callbacks = lc.active_callbacks.saturating_sub(1);
                if lc.active_callbacks == 0 {
                    self.ctx.lifecycle_cv.notify_all();
                    if lc.handle_dropped && lc.terminal_seen && !lc.win32_ref_released {
                        lc.win32_ref_released = true;
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            };
            if release_win32 {
                unsafe { drop(Arc::from_raw(Arc::as_ptr(&self.ctx))) };
            }
        }
    }

    /// Acquires an active-callback lease on `BrowseCtx` while Win32's ref is still alive,
    /// ensuring `BrowseCtx` cannot be freed until this guard drops and `terminal_seen` is observed.
    pub(super) unsafe fn try_enter_browse_callback(
        ctx_ptr: *const BrowseCtx,
    ) -> Option<ActiveBrowseCallbackGuard> {
        let ctx_ref = &*ctx_ptr;
        let mut lc = lock_unpoison(&ctx_ref.lifecycle);
        if lc.terminal_seen || ctx_ref.cancelled.load(Ordering::Acquire) {
            return None;
        }
        lc.active_callbacks += 1;
        Arc::increment_strong_count(ctx_ptr);
        let ctx = Arc::from_raw(ctx_ptr);
        drop(lc);
        Some(ActiveBrowseCallbackGuard { ctx })
    }

    /// Marks terminal Win32 browse status; releases Win32's Arc only when handle has already
    /// dropped and all active `status == 0` callbacks have drained (preventing UAF).
    pub(super) unsafe fn on_browse_terminal(ctx_ptr: *const BrowseCtx) {
        let release_win32 = {
            let ctx_ref = &*ctx_ptr;
            let mut lc = lock_unpoison(&ctx_ref.lifecycle);
            lc.terminal_seen = true;
            ctx_ref.lifecycle_cv.notify_all();
            if lc.handle_dropped && lc.active_callbacks == 0 && !lc.win32_ref_released {
                lc.win32_ref_released = true;
                true
            } else {
                false
            }
        };
        if release_win32 {
            drop(Arc::from_raw(ctx_ptr));
        }
    }

    pub(super) fn drop_browse_ctx(
        ctx: &Arc<BrowseCtx>,
        cancel_fn: impl FnOnce(*mut usize),
        wait_timeout: Duration,
    ) {
        let should_cancel =
            !ctx.cancelled.swap(true, Ordering::AcqRel) && !lock_unpoison(&ctx.lifecycle).terminal_seen;
        if should_cancel {
            cancel_fn(ctx.cancel.get());
        }
        let release_win32 = {
            let mut lc = lock_unpoison(&ctx.lifecycle);
            let deadline = Instant::now() + wait_timeout;
            while !lc.terminal_seen || lc.active_callbacks > 0 {
                let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                    break;
                };
                let (next, _) = wait_timeout_unpoison(&ctx.lifecycle_cv, lc, rem);
                lc = next;
            }
            lc.handle_dropped = true;
            if lc.terminal_seen && lc.active_callbacks == 0 && !lc.win32_ref_released {
                lc.win32_ref_released = true;
                true
            } else {
                false
            }
        };
        if release_win32 {
            unsafe { drop(Arc::from_raw(Arc::as_ptr(ctx))) };
        }
    }

    pub(super) struct NativeBrowseHandle {
        ctx: Arc<BrowseCtx>,
    }

    impl Drop for NativeBrowseHandle {
        fn drop(&mut self) {
            drop_browse_ctx(
                &self.ctx,
                |cancel| unsafe {
                    let _ = DnsServiceBrowseCancel(cancel);
                },
                Duration::from_secs(2),
            );
        }
    }

    /// Walks a Win32 `DNS_RECORDW` linked list, enforcing `wDataLength` bounds per record type,
    /// capping traversal at `MAX_DNS_RECORD_NODES`, and filtering A records to private/link-local IPv4.
    pub(super) unsafe fn parse_dns_record_list(head: *mut DnsRecordHeader) -> Vec<BrowseRecord> {
        let mut parsed = Vec::new();
        let mut cur = head;
        let mut nodes = 0usize;
        while !cur.is_null() && nodes < MAX_DNS_RECORD_NODES {
            nodes += 1;
            let hdr = &*cur;
            let data = cur.add(1).cast::<u8>();
            let data_len = hdr.data_length as usize;
            let ttl = clamp_mdns_ttl(hdr.ttl);
            match hdr.record_type {
                1 if data_len >= 4 => {
                    let bytes = std::slice::from_raw_parts(data, 4);
                    let addr = IpAddr::V4(Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3]));
                    if is_allowed_mdns_ip(addr) {
                        parsed.push(BrowseRecord {
                            name: from_wide(hdr.name),
                            record_type: 1,
                            ttl,
                            target: None,
                            port: 0,
                            address: Some(addr),
                            model: None,
                        });
                    }
                }
                33 if data_len >= size_of::<*const u16>() + 6 => {
                    let target_ptr = data.cast::<*const u16>().read_unaligned();
                    let port = data
                        .add(size_of::<*const u16>() + 4)
                        .cast::<u16>()
                        .read_unaligned();
                    parsed.push(BrowseRecord {
                        name: from_wide(hdr.name),
                        record_type: 33,
                        ttl,
                        target: Some(from_wide(target_ptr)),
                        port,
                        address: None,
                        model: None,
                    });
                }
                16 => {
                    if let Some(model) = extract_model_from_txt_data(data, data_len) {
                        parsed.push(BrowseRecord {
                            name: from_wide(hdr.name),
                            record_type: 16,
                            ttl,
                            target: None,
                            port: 0,
                            address: None,
                            model: Some(model),
                        });
                    }
                }
                12 if data_len >= size_of::<*const u16>() => {
                    let target_ptr = data.cast::<*const u16>().read_unaligned();
                    parsed.push(BrowseRecord {
                        name: from_wide(hdr.name),
                        record_type: 12,
                        ttl,
                        target: Some(from_wide(target_ptr)),
                        port: 0,
                        address: None,
                        model: None,
                    });
                }
                _ => {}
            }
            cur = hdr.next;
        }
        parsed
    }

    extern "system" fn browse_callback(
        status: u32,
        context: *mut c_void,
        records: *mut DnsRecordHeader,
    ) {
        if context.is_null() {
            if !records.is_null() {
                unsafe { DnsRecordListFree(records, DNS_FREE_RECORD_LIST) };
            }
            return;
        }
        let ctx_ptr = context.cast::<BrowseCtx>() as *const BrowseCtx;

        if status != 0 {
            if !records.is_null() {
                unsafe { DnsRecordListFree(records, DNS_FREE_RECORD_LIST) };
            }
            unsafe { on_browse_terminal(ctx_ptr) };
            return;
        }

        if records.is_null() {
            return;
        }

        let Some(guard) = (unsafe { try_enter_browse_callback(ctx_ptr) }) else {
            unsafe { DnsRecordListFree(records, DNS_FREE_RECORD_LIST) };
            return;
        };
        let parsed = unsafe { parse_dns_record_list(records) };
        unsafe { DnsRecordListFree(records, DNS_FREE_RECORD_LIST) };

        if !parsed.is_empty() && !guard.ctx.cancelled.load(Ordering::Acquire) {
            (guard.ctx.on_records)(parsed);
        }
    }

    pub(super) fn new_browse_ctx<F>(service: &str, on_records: F) -> Arc<BrowseCtx>
    where
        F: Fn(Vec<BrowseRecord>) + Send + Sync + 'static,
    {
        Arc::new(BrowseCtx {
            _name: to_wide(service),
            cancel: UnsafeCell::new(0),
            cancelled: AtomicBool::new(false),
            lifecycle: Mutex::new(BrowseLifecycle {
                active_callbacks: 0,
                terminal_seen: false,
                handle_dropped: false,
                win32_ref_released: false,
            }),
            lifecycle_cv: Condvar::new(),
            on_records: Box::new(on_records),
        })
    }

    pub(super) fn start_native_browse<F>(service: &str, on_records: F) -> Result<NativeBrowseHandle, u32>
    where
        F: Fn(Vec<BrowseRecord>) + Send + Sync + 'static,
    {
        let ctx = new_browse_ctx(service, on_records);
        let raw_ctx = Arc::into_raw(Arc::clone(&ctx));
        let req = DnsServiceBrowseRequest {
            version: DNS_QUERY_REQUEST_VERSION1,
            interface_index: 0,
            query_name: ctx._name.as_ptr(),
            callback: browse_callback,
            query_context: raw_ctx as *mut c_void,
        };
        let res = unsafe { DnsServiceBrowse(&req, ctx.cancel.get()) };
        if res != DNS_REQUEST_PENDING {
            let release = {
                let mut lc = lock_unpoison(&ctx.lifecycle);
                lc.terminal_seen = true;
                lc.handle_dropped = true;
                if !lc.win32_ref_released {
                    lc.win32_ref_released = true;
                    true
                } else {
                    false
                }
            };
            if release {
                unsafe { drop(Arc::from_raw(raw_ctx)) };
            }
            return Err(res);
        }
        Ok(NativeBrowseHandle { ctx })
    }

    type ResolveWait = CallbackWait<Option<BrowseRecord>>;

    extern "system" fn resolve_callback(
        status: u32,
        context: *mut c_void,
        instance: *mut DnsServiceInstance,
    ) {
        if context.is_null() {
            if !instance.is_null() {
                unsafe { DnsServiceFreeInstance(instance) };
            }
            return;
        }
        let wait = unsafe { Arc::from_raw(context.cast::<ResolveWait>()) };
        let record = if status == 0 && !instance.is_null() {
            unsafe {
                let inst = &*instance;
                let addr = if inst.ip4_address.is_null() {
                    None
                } else {
                    let bytes = (*inst.ip4_address).to_ne_bytes();
                    let ip = IpAddr::V4(Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3]));
                    is_allowed_mdns_ip(ip).then_some(ip)
                };
                let model = extract_model_from_instance_props(inst);
                Some(BrowseRecord {
                    name: from_wide(inst.instance_name),
                    record_type: 33,
                    ttl: 0,
                    target: if inst.host_name.is_null() {
                        None
                    } else {
                        Some(from_wide(inst.host_name))
                    },
                    port: inst.port,
                    address: addr,
                    model,
                })
            }
        } else {
            None
        };
        if !instance.is_null() {
            unsafe { DnsServiceFreeInstance(instance) };
        }
        wait.complete(record);
    }

    pub(super) fn resolve_native_instance(instance: &str, ttl: u32) -> Option<BrowseRecord> {
        let wait = ResolveWait::with_name(to_wide(instance));
        let raw_ctx = Arc::into_raw(Arc::clone(&wait));
        let req = DnsServiceResolveRequest {
            version: DNS_QUERY_REQUEST_VERSION1,
            interface_index: 0,
            query_name: wait.name_ptr(),
            callback: resolve_callback,
            query_context: raw_ctx as *mut c_void,
        };
        let cancel_ptr = wait.cancel_ptr();
        let res = unsafe { DnsServiceResolve(&req, cancel_ptr) };
        if res != DNS_REQUEST_PENDING {
            unsafe { drop(Arc::from_raw(raw_ctx)) };
            return None;
        }

        let resolved = wait.wait_timeout(Duration::from_secs(3)).or_else(|| {
            let _ = unsafe { DnsServiceResolveCancel(cancel_ptr) };
            wait.wait_timeout(Duration::from_secs(3))
        });
        resolved.flatten().map(|mut rec| {
            rec.ttl = clamp_mdns_ttl(ttl);
            rec
        })
    }
}

#[cfg(windows)]
use win_dnssd::{resolve_native_instance, start_native_browse, NativeBrowseHandle};

#[cfg(test)]
pub(crate) mod prop_bridge {
    use super::*;

    pub(crate) const MAX_DISCOVERY_ENTRIES: usize = super::MAX_DISCOVERY_ENTRIES;
    pub(crate) const MAX_CONCURRENT_RESOLVERS: usize = super::MAX_CONCURRENT_RESOLVERS;

    pub(crate) fn clamp_mdns_ttl(ttl: u32) -> u32 {
        super::clamp_mdns_ttl(ttl)
    }

    pub(crate) fn is_allowed_mdns_ip(addr: IpAddr) -> bool {
        super::is_allowed_mdns_ip(addr)
    }

    pub(crate) fn extract_model_from_txt_entries<S: AsRef<str>>(entries: &[S]) -> Option<String> {
        super::extract_model_from_txt_entries(entries)
    }

    pub(crate) fn insert_bounded_check(keys: &[u32]) -> usize {
        let mut map = HashMap::new();
        for &k in keys {
            super::insert_bounded(&mut map, k, k, MAX_DISCOVERY_ENTRIES);
        }
        map.len()
    }

    pub(crate) fn test_ap20_concurrent_refresh_no_deadlock() -> Result<(), String> {
        let disc = Arc::new(AirPlayDiscovery::new(Arc::new(|| {})));
        let (tx, rx) = std::sync::mpsc::channel();
        let d1 = Arc::clone(&disc);
        let d2 = Arc::clone(&disc);
        let t1 = std::thread::spawn(move || {
            for _ in 0..3 {
                d1.refresh();
                let _ = d1.speakers();
            }
            let _ = tx.send(());
        });
        let t2 = std::thread::spawn(move || {
            for _ in 0..3 {
                d2.refresh();
                let _ = d2.speakers();
            }
        });
        if rx.recv_timeout(Duration::from_secs(3)).is_err() {
            return Err("AP-20: concurrent AirPlayDiscovery::refresh() deadlocked!".into());
        }
        let _ = t1.join();
        let _ = t2.join();
        disc.shutdown();
        Ok(())
    }

    pub(crate) fn resolver_slot_cap_check(attempts: usize) -> Result<(), String> {
        let active = Arc::new(AtomicUsize::new(0));
        let mut guards = Vec::new();
        for _ in 0..attempts {
            if let Some(g) = ResolverSlotGuard::try_acquire(&active) {
                if active.load(Ordering::SeqCst) > MAX_CONCURRENT_RESOLVERS {
                    return Err("B25: ResolverSlotGuard exceeded MAX_CONCURRENT_RESOLVERS".into());
                }
                guards.push(g);
            }
        }
        if guards.len() != attempts.min(MAX_CONCURRENT_RESOLVERS) {
            return Err(format!(
                "B25: expected {} guards, got {}",
                attempts.min(MAX_CONCURRENT_RESOLVERS),
                guards.len()
            ));
        }
        drop(guards);
        if active.load(Ordering::SeqCst) != 0 {
            return Err("B25: active resolver count leaked after drop".into());
        }
        Ok(())
    }

    #[cfg(windows)]
    pub(crate) fn test_ap21_txt_ffi_truncated(buf: &[u8]) -> Option<String> {
        // SAFETY: `extract_model_from_txt_data` strictly bounds-checks `data_len` before reading pointers.
        unsafe { win_dnssd::extract_model_from_txt_data(buf.as_ptr(), buf.len()) }
    }

    /// AP-22: Exercises real `try_enter_browse_callback`, `on_browse_terminal`, `drop_browse_ctx`,
    /// and `ActiveBrowseCallbackGuard` across randomized callback / cancel / terminal orderings.
    #[cfg(windows)]
    pub(crate) fn test_ap22_browse_lifecycle_no_uaf(
        n_callbacks: usize,
        drop_before_terminal: bool,
    ) -> Result<(), String> {
        use win_dnssd::{drop_browse_ctx, on_browse_terminal, try_enter_browse_callback, BrowseCtx};

        let ctx = Arc::new(BrowseCtx::new_for_test());
        let raw_ptr = Arc::into_raw(Arc::clone(&ctx)); // simulates Win32's held Arc ref
        let mut guards = Vec::new();
        for _ in 0..n_callbacks {
            if let Some(g) = unsafe { try_enter_browse_callback(raw_ptr) } {
                guards.push(g);
            }
        }
        if drop_before_terminal {
            // Drop handle with 0ms wait while callbacks & terminal are still pending
            drop_browse_ctx(&ctx, |_| {}, Duration::from_millis(0));
            // Terminal arrives while active callbacks may still be held: MUST NOT UAF!
            unsafe { on_browse_terminal(raw_ptr) };
            // New callback after terminal MUST be rejected
            if unsafe { try_enter_browse_callback(raw_ptr) }.is_some() {
                return Err("AP-22: callback entered after terminal status".into());
            }
            drop(guards);
        } else {
            unsafe { on_browse_terminal(raw_ptr) };
            drop(guards);
            drop_browse_ctx(&ctx, |_| {}, Duration::from_millis(0));
        }
        let sc = Arc::strong_count(&ctx);
        if sc != 1 {
            return Err(format!("AP-22: expected strong_count == 1 after drain, got {sc}"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_name_strips_raop_mac_and_service_suffix() {
        assert_eq!(
            parse_instance_name("HomePod mini._airplay._tcp.local."),
            "HomePod mini"
        );
        assert_eq!(
            parse_instance_name("AABBCCDDEEFF@HomePod mini._raop._tcp.local."),
            "HomePod mini"
        );
    }

    #[test]
    fn extracts_model_and_am_from_txt_entries_case_insensitively() {
        assert_eq!(
            extract_model_from_txt_entries(&[
                "acl=0",
                "deviceid=AA:BB:CC:DD:EE:FF",
                "model=AudioAccessory5,1",
            ]),
            Some("AudioAccessory5,1".to_string())
        );
        assert_eq!(
            extract_model_from_txt_entries(&["ch=2", "AM=AudioAccessory6,1", "cn=0,1,2,3"]),
            Some("AudioAccessory6,1".to_string())
        );
        // `model` takes precedence over `am` regardless of order.
        assert_eq!(
            extract_model_from_txt_entries(&["am=AppleTV6,2", "MODEL=AppleTV14,1"]),
            Some("AppleTV14,1".to_string())
        );
        // Ignores valueless flags and empty values.
        assert_eq!(
            extract_model_from_txt_entries(&["flag", "model=", "am=   ", "pk=abc=def"]),
            None
        );
    }

    #[test]
    fn classifies_apple_official_models() {
        assert_eq!(
            classify_device_kind(Some("AudioAccessory5,1"), "거실 스피커"),
            AirPlayDeviceKind::HomepodMini
        );
        assert_eq!(
            classify_device_kind(Some("AudioAccessory1,1"), "거실"),
            AirPlayDeviceKind::Homepod
        );
        assert_eq!(
            classify_device_kind(Some("AudioAccessory1,2"), "거실"),
            AirPlayDeviceKind::Homepod
        );
        assert_eq!(
            classify_device_kind(Some("AudioAccessory6,1"), "서재"),
            AirPlayDeviceKind::Homepod
        );
        assert_eq!(
            classify_device_kind(Some("AppleTV14,1"), "Living Room"),
            AirPlayDeviceKind::AppleTv
        );
        assert_eq!(
            classify_device_kind(Some("AppleTV6,2"), "안방"),
            AirPlayDeviceKind::AppleTv
        );
        assert_eq!(
            classify_device_kind(Some("iPhone16,2"), "Phone"),
            AirPlayDeviceKind::Iphone
        );
        assert_eq!(
            classify_device_kind(Some("iPad14,5"), "Tablet"),
            AirPlayDeviceKind::Ipad
        );
        for mac_model in [
            "Mac14,2",
            "Mac15,6",
            "MacBookPro18,1",
            "MacBookAir10,1",
            "iMac21,1",
            "Macmini9,1",
            "MacPro7,1",
            "MacStudio1,1",
            "VirtualMac2,1",
        ] {
            assert_eq!(
                classify_device_kind(Some(mac_model), "Desk"),
                AirPlayDeviceKind::Mac,
                "expected Mac for model {mac_model}"
            );
        }
    }

    #[test]
    fn classifies_third_party_tvs_soundbars_and_speakers() {
        for tv_model in [
            "Samsung QLED 65",
            "Samsung Neo QLED",
            "The Frame 55",
            "Crystal UHD 50",
            "QN90B",
            "QN65S95CAFXZA",
            "Samsung S95C OLED",
            "UN55TU8000",
            "QA65Q70B",
            "UA55AU7000",
            "QE55Q80B",
            "LS03B",
            "LG webOS TV OLED55C2PSA",
            "OLED65C3",
            "55QNED80URA",
            "NanoCell 75",
            "LG TV",
            "LG webOS",
            "BRAVIA 4K VH21",
            "XR-65A95L",
            "KD-55X85J",
            "XBR-65A8H",
            "VIZIO M55Q7-H1",
            "Roku TV 7000X",
            "Hisense 65U8K",
            "TCL 65QM850G",
            "Panasonic TV",
            "Philips TV",
            "Smart TV",
        ] {
            assert_eq!(
                classify_device_kind(Some(tv_model), "Living Room"),
                AirPlayDeviceKind::Tv,
                "expected Tv for model {tv_model}"
            );
        }

        for bar_model in [
            "Bose Smart Soundbar 900",
            "Sonos Beam",
            "Sonos Beam (Gen 2)",
            "Sonos Arc",
            "Sonos Arc Ultra",
            "Sonos Ray",
            "Sonos Playbar",
            "Sonos Playbase",
            "Sony HT-A7000",
            "Sony HT-S400",
            "Samsung HW-Q990C",
            "Samsung HW-S60B",
            "LG SN11RG",
            "LG SP8YA",
            "LG S95QR",
            "JBL Bar 9.1",
            "Vizio M512a-H6 Soundbar",
        ] {
            assert_eq!(
                classify_device_kind(Some(bar_model), "Living Room"),
                AirPlayDeviceKind::Soundbar,
                "expected Soundbar for model {bar_model}"
            );
        }

        // Guard against false positives on regular speakers whose names contain short codes.
        for speaker_model in [
            "Sonos One",
            "Sonos Era 100",
            "Bose Home Speaker 500",
            "Bose SoundLink",
            "Bluesound PULSE M",
            "Beosound A5",
            "AirPort10,115",
            "ShairportSync",
        ] {
            assert_eq!(
                classify_device_kind(Some(speaker_model), "Bedroom"),
                AirPlayDeviceKind::Speaker,
                "expected Speaker for model {speaker_model}"
            );
        }
    }

    #[test]
    fn classifies_korean_and_english_name_fallbacks() {
        assert_eq!(
            classify_device_kind(None, "거실 홈팟 미니"),
            AirPlayDeviceKind::HomepodMini
        );
        assert_eq!(
            classify_device_kind(None, "서재 홈팟미니"),
            AirPlayDeviceKind::HomepodMini
        );
        assert_eq!(
            classify_device_kind(None, "HomePod mini"),
            AirPlayDeviceKind::HomepodMini
        );
        assert_eq!(
            classify_device_kind(None, "거실 홈팟"),
            AirPlayDeviceKind::Homepod
        );
        assert_eq!(
            classify_device_kind(None, "Living Room HomePod"),
            AirPlayDeviceKind::Homepod
        );
        assert_eq!(
            classify_device_kind(None, "거실 애플 TV"),
            AirPlayDeviceKind::AppleTv
        );
        assert_eq!(
            classify_device_kind(None, "Apple TV 4K"),
            AirPlayDeviceKind::AppleTv
        );
        assert_eq!(
            classify_device_kind(None, "안방 사운드바"),
            AirPlayDeviceKind::Soundbar
        );
        assert_eq!(
            classify_device_kind(None, "Living Room Soundbar"),
            AirPlayDeviceKind::Soundbar
        );
        for tv_name in [
            "거실 TV",
            "거실TV",
            "안방 티비",
            "거실 텔레비전",
            "LG OLED65",
            "Samsung QLED",
            "Sony BRAVIA",
        ] {
            assert_eq!(
                classify_device_kind(None, tv_name),
                AirPlayDeviceKind::Tv,
                "expected Tv for name {tv_name}"
            );
        }
        for mac_name in ["민수의 맥북", "서재 아이맥", "MacBook Pro", "Studio iMac"] {
            assert_eq!(
                classify_device_kind(None, mac_name),
                AirPlayDeviceKind::Mac,
                "expected Mac for name {mac_name}"
            );
        }
        assert_eq!(
            classify_device_kind(None, "내 아이폰"),
            AirPlayDeviceKind::Iphone
        );
        assert_eq!(
            classify_device_kind(None, "Jimin's iPhone"),
            AirPlayDeviceKind::Iphone
        );
        assert_eq!(
            classify_device_kind(None, "내 아이패드"),
            AirPlayDeviceKind::Ipad
        );
        assert_eq!(
            classify_device_kind(None, "iPad Air"),
            AirPlayDeviceKind::Ipad
        );
        assert_eq!(
            classify_device_kind(None, "거실 스피커"),
            AirPlayDeviceKind::Speaker
        );
        assert_eq!(
            classify_device_kind(Some("ShairportSync"), "안방 홈팟 미니"),
            AirPlayDeviceKind::HomepodMini
        );
    }

    #[test]
    fn device_kind_serde_kebab_case_roundtrip_and_speaker_info_json() {
        let cases = [
            (AirPlayDeviceKind::HomepodMini, "\"homepod-mini\""),
            (AirPlayDeviceKind::Homepod, "\"homepod\""),
            (AirPlayDeviceKind::AppleTv, "\"apple-tv\""),
            (AirPlayDeviceKind::Tv, "\"tv\""),
            (AirPlayDeviceKind::Soundbar, "\"soundbar\""),
            (AirPlayDeviceKind::Mac, "\"mac\""),
            (AirPlayDeviceKind::Iphone, "\"iphone\""),
            (AirPlayDeviceKind::Ipad, "\"ipad\""),
            (AirPlayDeviceKind::Speaker, "\"speaker\""),
        ];
        for (kind, expected_json) in cases {
            let serialized = serde_json::to_string(&kind).unwrap();
            assert_eq!(serialized, expected_json);
            let deserialized: AirPlayDeviceKind = serde_json::from_str(&serialized).unwrap();
            assert_eq!(deserialized, kind);
        }
        assert_eq!(AirPlayDeviceKind::default(), AirPlayDeviceKind::Speaker);

        let speaker = DiscoveredSpeaker {
            id: "HomePod-mini.local".to_string(),
            name: "거실".to_string(),
            address: IpAddr::V4(Ipv4Addr::new(192, 168, 1, 42)),
            port: 7000,
            model: Some("AudioAccessory5,1".to_string()),
            device_kind: AirPlayDeviceKind::HomepodMini,
        };
        let info = crate::audio::airplay::AirPlaySpeakerInfo::from(&speaker);
        let json: serde_json::Value = serde_json::to_value(&info).unwrap();
        assert_eq!(json["model"], "AudioAccessory5,1");
        assert_eq!(json["deviceKind"], "homepod-mini");
    }

    #[cfg(windows)]
    #[test]
    fn windows_txt_data_and_service_instance_ffi_extraction() {
        use std::ffi::c_void;
        use std::mem::{offset_of, size_of};
        use win_dnssd::{
            extract_model_from_instance_props, extract_model_from_txt_data, to_wide,
            DnsRecordHeader, DnsServiceInstance, DnsTxtDataW,
        };

        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(size_of::<DnsRecordHeader>(), 32);
            assert_eq!(offset_of!(DnsTxtDataW, string_count), 0);
            assert_eq!(offset_of!(DnsTxtDataW, string_array), 8);
            assert_eq!(offset_of!(DnsServiceInstance, port), 32);
            assert_eq!(offset_of!(DnsServiceInstance, property_count), 40);
            assert_eq!(offset_of!(DnsServiceInstance, keys), 48);
            assert_eq!(offset_of!(DnsServiceInstance, values), 56);
        }

        // Verify DNS_TXT_DATAW multi-entry layout with 64-bit alignment padding and a null slot.
        #[repr(C)]
        struct TxtBuf3 {
            string_count: u32,
            string_array: [*mut u16; 3],
        }
        let mut s0 = to_wide("acl=0");
        let mut s2 = to_wide("model=AudioAccessory5,1");
        let txt_buf = TxtBuf3 {
            string_count: 3,
            string_array: [s0.as_mut_ptr(), std::ptr::null_mut(), s2.as_mut_ptr()],
        };
        let model = unsafe {
            extract_model_from_txt_data(
                (&txt_buf as *const TxtBuf3).cast::<u8>(),
                size_of::<TxtBuf3>(),
            )
        };
        assert_eq!(model.as_deref(), Some("AudioAccessory5,1"));

        // Truncated wDataLength must reject cleanly without dereferencing out-of-bounds pointers.
        let bogus_ptr = 0xDEAD_BEEFusize as *mut u16;
        let truncated_txt = TxtBuf3 {
            string_count: 3,
            string_array: [bogus_ptr, bogus_ptr, bogus_ptr],
        };
        for bad_len in [0usize, 2, 4, 8, offset_of!(DnsTxtDataW, string_array) + size_of::<*const u16>()] {
            let res = unsafe {
                extract_model_from_txt_data(
                    (&truncated_txt as *const TxtBuf3).cast::<u8>(),
                    bad_len,
                )
            };
            assert_eq!(res, None, "truncated wDataLength={bad_len} must return None");
        }

        // Verify DnsServiceInstance key/value array parsing (including null entry & case-insensitivity).
        let mut k0 = to_wide("deviceid");
        let mut v0 = to_wide("AA:BB:CC:DD:EE:FF");
        let mut k1 = to_wide("AM");
        let mut v1 = to_wide("AppleTV14,1");
        let mut keys = [k0.as_mut_ptr(), std::ptr::null_mut(), k1.as_mut_ptr()];
        let mut vals = [v0.as_mut_ptr(), std::ptr::null_mut(), v1.as_mut_ptr()];
        let inst = DnsServiceInstance {
            instance_name: std::ptr::null_mut(),
            host_name: std::ptr::null_mut(),
            ip4_address: std::ptr::null_mut(),
            ip6_address: std::ptr::null_mut::<c_void>(),
            port: 7000,
            priority: 0,
            weight: 0,
            property_count: 3,
            keys: keys.as_mut_ptr(),
            values: vals.as_mut_ptr(),
            interface_index: 0,
        };
        let resolved_model = unsafe { extract_model_from_instance_props(&inst) };
        assert_eq!(resolved_model.as_deref(), Some("AppleTV14,1"));

        // Null pointers / zero count return None safely.
        let empty_inst = DnsServiceInstance {
            property_count: 0,
            keys: std::ptr::null_mut(),
            values: std::ptr::null_mut(),
            ..inst
        };
        assert_eq!(unsafe { extract_model_from_instance_props(&empty_inst) }, None);
    }

    #[cfg(windows)]
    fn rec_a(name: &str, ip: [u8; 4]) -> BrowseRecord {
        BrowseRecord {
            name: name.to_string(),
            record_type: 1,
            ttl: 120,
            target: None,
            port: 0,
            address: Some(IpAddr::V4(Ipv4Addr::from(ip))),
            model: None,
        }
    }

    #[cfg(windows)]
    fn rec_srv(name: &str, target: &str, port: u16) -> BrowseRecord {
        BrowseRecord {
            name: name.to_string(),
            record_type: 33,
            ttl: 120,
            target: Some(target.to_string()),
            port,
            address: None,
            model: None,
        }
    }

    #[cfg(windows)]
    fn rec_txt(name: &str, model: &str) -> BrowseRecord {
        BrowseRecord {
            name: name.to_string(),
            record_type: 16,
            ttl: 120,
            target: None,
            port: 0,
            address: None,
            model: Some(model.to_string()),
        }
    }

    #[cfg(windows)]
    #[test]
    fn browse_only_txt_and_raop_model_fallback_merging() {
        let disc = AirPlayDiscovery::new(Arc::new(|| {}));
        // Browse-only discovery: `_airplay._tcp` SRV has no TXT yet, `_raop._tcp` has `am` TXT.
        handle_browse_records(
            &disc.inner,
            vec![
                rec_a("Living-HomePod.local.", [192, 168, 1, 10]),
                rec_srv("거실._airplay._tcp.local.", "Living-HomePod.local", 7000),
                rec_srv(
                    "AABBCCDDEEFF@거실._raop._tcp.local.",
                    "Living-HomePod.local.",
                    7000,
                ),
                rec_txt("AABBCCDDEEFF@거실._raop._tcp.local", "AudioAccessory5,1"),
            ],
        );

        let speakers = disc.speakers();
        assert_eq!(speakers.len(), 1);
        assert_eq!(speakers[0].id, "Living-HomePod.local");
        assert_eq!(speakers[0].name, "거실");
        assert_eq!(speakers[0].model.as_deref(), Some("AudioAccessory5,1"));
        assert_eq!(speakers[0].device_kind, AirPlayDeviceKind::HomepodMini);

        // Once `_airplay._tcp` TXT arrives, it takes precedence over `_raop._tcp`.
        handle_browse_records(
            &disc.inner,
            vec![rec_txt("거실._airplay._tcp.local.", "AudioAccessory6,1")],
        );
        let updated = disc.speakers();
        assert_eq!(updated.len(), 1);
        assert_eq!(updated[0].model.as_deref(), Some("AudioAccessory6,1"));
        assert_eq!(updated[0].device_kind, AirPlayDeviceKind::Homepod);
    }

    #[cfg(windows)]
    #[test]
    fn duplicate_mdns_ttl_renewals_suppress_redundant_on_changed_callbacks() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let notifications = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&notifications);
        let disc = AirPlayDiscovery::new(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));

        let initial_batch = || {
            vec![
                rec_a("Desk-Mini.local.", [192, 168, 1, 55]),
                rec_srv("서재._airplay._tcp.local.", "Desk-Mini.local", 7000),
                rec_txt("서재._airplay._tcp.local.", "AudioAccessory5,1"),
            ]
        };

        // First discovery emits once.
        handle_browse_records(&disc.inner, initial_batch());
        assert_eq!(notifications.load(Ordering::SeqCst), 1);

        // 5 identical TTL renewals emit ZERO additional callbacks.
        for _ in 0..5 {
            handle_browse_records(&disc.inner, initial_batch());
        }
        assert_eq!(
            notifications.load(Ordering::SeqCst),
            1,
            "unchanged mDNS TTL renewals must not trigger redundant IPC emissions"
        );

        // Actual IP change emits again.
        handle_browse_records(
            &disc.inner,
            vec![rec_a("Desk-Mini.local.", [192, 168, 1, 56])],
        );
        assert_eq!(notifications.load(Ordering::SeqCst), 2);
        assert_eq!(
            disc.speakers()[0].address,
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 56))
        );
    }

    #[cfg(windows)]
    #[test]
    fn mdns_discovery_enforces_lan_ips_ttl_clamp_bounds_and_record_truncation() {
        use win_dnssd::{parse_dns_record_list, to_wide, DnsRecordHeader};

        // 1. IP filter accepts only RFC1918 private + IPv4 link-local addresses.
        assert!(is_allowed_mdns_ip(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10))));
        assert!(is_allowed_mdns_ip(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))));
        assert!(is_allowed_mdns_ip(IpAddr::V4(Ipv4Addr::new(172, 16, 4, 2))));
        assert!(is_allowed_mdns_ip(IpAddr::V4(Ipv4Addr::new(169, 254, 12, 34))));
        for bad_ip in [
            Ipv4Addr::UNSPECIFIED,
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::new(8, 8, 8, 8),
            Ipv4Addr::new(224, 0, 0, 251),
            Ipv4Addr::BROADCAST,
        ] {
            assert!(!is_allowed_mdns_ip(IpAddr::V4(bad_ip)), "must reject {bad_ip}");
        }

        // 2. TTL clamp enforces 1..=3600s.
        assert_eq!(clamp_mdns_ttl(0), 1);
        assert_eq!(clamp_mdns_ttl(120), 120);
        assert_eq!(clamp_mdns_ttl(u32::MAX), 3600);

        // 3. Truncated A / PTR / SRV / TXT records in linked list are skipped safely, and
        // non-private A records are dropped.
        #[repr(C)]
        struct FakeRecord {
            hdr: DnsRecordHeader,
            payload: [u8; 32],
        }
        let mut name = to_wide("Evil.local.");
        let mut rec_trunc_a = FakeRecord {
            hdr: DnsRecordHeader {
                next: std::ptr::null_mut(),
                name: name.as_mut_ptr(),
                record_type: 1,
                data_length: 3, // < 4
                flags: 0,
                ttl: 60,
                reserved: 0,
            },
            payload: [192, 168, 1, 9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        };
        let mut rec_pub_a = FakeRecord {
            hdr: DnsRecordHeader {
                next: &mut rec_trunc_a.hdr,
                name: name.as_mut_ptr(),
                record_type: 1,
                data_length: 4,
                flags: 0,
                ttl: 60,
                reserved: 0,
            },
            payload: [8, 8, 8, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        };
        let mut rec_trunc_srv = FakeRecord {
            hdr: DnsRecordHeader {
                next: &mut rec_pub_a.hdr,
                name: name.as_mut_ptr(),
                record_type: 33,
                data_length: 4, // < size_of::<*const u16>() + 6
                flags: 0,
                ttl: 60,
                reserved: 0,
            },
            payload: [0xFF; 32],
        };
        let mut rec_trunc_ptr = FakeRecord {
            hdr: DnsRecordHeader {
                next: &mut rec_trunc_srv.hdr,
                name: name.as_mut_ptr(),
                record_type: 12,
                data_length: 2, // < size_of::<*const u16>()
                flags: 0,
                ttl: 60,
                reserved: 0,
            },
            payload: [0xFF; 32],
        };
        let parsed = unsafe { parse_dns_record_list(&mut rec_trunc_ptr.hdr) };
        assert!(parsed.is_empty(), "all truncated and public-IP records must be rejected");

        // 4. Discovery maps cap at MAX_DISCOVERY_ENTRIES (256).
        let disc = AirPlayDiscovery::new(Arc::new(|| {}));
        let mut flood = Vec::new();
        for i in 0..300u16 {
            flood.push(rec_a(
                &format!("host-{i}.local."),
                [10, 0, (i / 250) as u8, (i % 250) as u8 + 1],
            ));
            flood.push(rec_srv(
                &format!("spk-{i}._airplay._tcp.local."),
                &format!("host-{i}.local."),
                7000,
            ));
        }
        handle_browse_records(&disc.inner, flood);
        let guard = lock_unpoison(&disc.inner);
        assert_eq!(guard.addresses.len(), MAX_DISCOVERY_ENTRIES);
        assert_eq!(guard.services.len(), MAX_DISCOVERY_ENTRIES);
    }

    #[cfg(windows)]
    #[test]
    fn ap20_and_ap22_browse_ctx_drains_callbacks_and_drops_outside_discovery_lock() {
        use std::sync::Barrier;
        use win_dnssd::{
            drop_browse_ctx, new_browse_ctx, on_browse_terminal, try_enter_browse_callback,
        };

        // AP-20: Concurrent `refresh()` drops displaced handles outside `DiscoveryInner` without deadlock.
        let disc = Arc::new(AirPlayDiscovery::new(Arc::new(|| {})));
        let d1 = Arc::clone(&disc);
        let d2 = Arc::clone(&disc);
        let t1 = std::thread::spawn(move || d1.refresh());
        let t2 = std::thread::spawn(move || d2.refresh());
        t1.join().unwrap();
        t2.join().unwrap();
        disc.shutdown();

        // AP-22 Case 1: Concurrent status==0 callback + NativeBrowseHandle::drop + status!=0 terminal.
        let ctx = new_browse_ctx("_airplay._tcp.local", |_| {});
        let weak = Arc::downgrade(&ctx);
        let raw_ctx = Arc::into_raw(Arc::clone(&ctx)) as usize;

        let active_entered = Arc::new(Barrier::new(2));
        let release_active = Arc::new(Barrier::new(2));
        let b1 = Arc::clone(&active_entered);
        let b2 = Arc::clone(&release_active);

        let cb_thread = std::thread::spawn(move || {
            let guard = unsafe { try_enter_browse_callback(raw_ctx as *const win_dnssd::BrowseCtx) }
                .expect("callback must enter before cancel");
            b1.wait();
            b2.wait();
            drop(guard);
        });

        active_entered.wait();

        let drop_thread = std::thread::spawn(move || {
            drop_browse_ctx(
                &ctx,
                |_| {
                    // Simulate Win32 firing ERROR_CANCELLED concurrently while status==0 is active.
                    unsafe { on_browse_terminal(raw_ctx as *const win_dnssd::BrowseCtx) };
                },
                Duration::from_secs(2),
            );
            drop(ctx);
        });

        // Give drop_thread time to observe terminal_seen; BrowseCtx MUST stay alive while cb_thread holds guard.
        std::thread::sleep(Duration::from_millis(30));
        assert!(
            weak.upgrade().is_some(),
            "BrowseCtx must NOT be freed while an active status==0 callback is running"
        );

        release_active.wait();
        cb_thread.join().unwrap();
        drop_thread.join().unwrap();
        assert!(
            weak.upgrade().is_none(),
            "BrowseCtx must be freed cleanly once both callback and handle finish"
        );

        // AP-22 Case 2: Timeout on drop + late terminal callback frees cleanly without UAF or permanent leak.
        let ctx2 = new_browse_ctx("_raop._tcp.local", |_| {});
        let weak2 = Arc::downgrade(&ctx2);
        let raw2 = Arc::into_raw(Arc::clone(&ctx2)) as usize;
        drop_browse_ctx(&ctx2, |_| {}, Duration::from_millis(10));
        drop(ctx2);
        assert!(
            weak2.upgrade().is_some(),
            "timed-out cancel must keep Win32 Arc alive until terminal callback arrives"
        );
        unsafe { on_browse_terminal(raw2 as *const win_dnssd::BrowseCtx) };
        assert!(
            weak2.upgrade().is_none(),
            "late terminal callback must release Win32 Arc cleanly"
        );
    }
}
