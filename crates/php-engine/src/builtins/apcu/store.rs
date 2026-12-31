//! Process-wide sharded APCu user cache.
//!
//! Entries live outside request heap accounting. Each shard has its own
//! `RwLock` so independent keys do not serialize on a single mutex.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use xxhash_rust::xxh3::xxh3_64;

use super::value::StoredValue;

pub const NUM_SHARDS: usize = 16;
const ENTRY_OVERHEAD: usize = 96;
const DELETED_CAP: usize = 128;
const CACHE_HEADER_BYTES: usize = 256;

#[derive(Clone)]
pub struct CacheConfig {
    pub max_bytes: usize,
    pub nslots: usize,
    pub gc_ttl: i64,
    pub ttl: i64,
    pub expunge_threshold: f64,
    pub slam_defense: bool,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            max_bytes: 32 * 1024 * 1024,
            nslots: 16384,
            gc_ttl: 3600,
            ttl: 0,
            expunge_threshold: 0.5,
            slam_defense: false,
        }
    }
}

impl CacheConfig {
    pub fn structure_bytes(&self) -> usize {
        CACHE_HEADER_BYTES.saturating_add(self.nslots.saturating_mul(8))
    }
}

#[derive(Clone)]
pub struct CacheEntry {
    pub key: Arc<[u8]>,
    pub value: StoredValue,
    pub ttl: i64,
    pub nhits: i64,
    pub ctime: i64,
    pub mtime: i64,
    pub dtime: i64,
    pub atime: i64,
    pub mem_size: i64,
    pub ref_count: i64,
}

struct LiveEntry {
    value: StoredValue,
    ttl: i64,
    nhits: AtomicI64,
    ctime: i64,
    mtime: AtomicI64,
    atime: AtomicI64,
    mem_size: usize,
}

impl LiveEntry {
    fn snapshot(&self, key: &[u8]) -> CacheEntry {
        CacheEntry {
            key: Arc::from(key),
            value: self.value.clone(),
            ttl: self.ttl,
            nhits: self.nhits.load(Ordering::Relaxed),
            ctime: self.ctime,
            mtime: self.mtime.load(Ordering::Relaxed),
            dtime: 0,
            atime: self.atime.load(Ordering::Relaxed),
            mem_size: self.mem_size as i64,
            ref_count: 0,
        }
    }

    fn hard_expired(&self, now: i64) -> bool {
        self.ttl != 0 && self.ctime.saturating_add(self.ttl) < now
    }

    fn expired(&self, cache_ttl: i64, now: i64) -> bool {
        self.hard_expired(now)
            || (self.ttl == 0
                && cache_ttl != 0
                && self.atime.load(Ordering::Relaxed).saturating_add(cache_ttl) < now)
    }
}

struct Shard {
    map: HashMap<Box<[u8]>, LiveEntry>,
}

impl Shard {
    fn new() -> Self {
        Self {
            map: HashMap::default(),
        }
    }
}

struct SlamKey {
    hash: u64,
    len: usize,
    mtime: i64,
    owner: u32,
}

pub struct ApcuCache {
    config: CacheConfig,
    shards: [RwLock<Shard>; NUM_SHARDS],
    deleted: Mutex<VecDeque<CacheEntry>>,
    bytes: AtomicUsize,
    entries: AtomicUsize,
    hits: AtomicI64,
    misses: AtomicI64,
    inserts: AtomicI64,
    cleanups: AtomicI64,
    expunges: AtomicI64,
    start_time: i64,
    slam: Mutex<SlamKey>,
    evict_cursor: AtomicUsize,
}

impl ApcuCache {
    pub fn new(config: CacheConfig) -> Self {
        let _paused = crate::mem::pause();
        Self {
            shards: std::array::from_fn(|_| RwLock::new(Shard::new())),
            deleted: Mutex::new(VecDeque::new()),
            bytes: AtomicUsize::new(0),
            entries: AtomicUsize::new(0),
            hits: AtomicI64::new(0),
            misses: AtomicI64::new(0),
            inserts: AtomicI64::new(0),
            cleanups: AtomicI64::new(0),
            expunges: AtomicI64::new(0),
            start_time: unix_now(),
            slam: Mutex::new(SlamKey {
                hash: 0,
                len: 0,
                mtime: 0,
                owner: 0,
            }),
            evict_cursor: AtomicUsize::new(0),
            config,
        }
    }

    fn shard_index(key: &[u8]) -> usize {
        (xxh3_64(key) as usize) & (NUM_SHARDS - 1)
    }

    fn shard(&self, key: &[u8]) -> &RwLock<Shard> {
        &self.shards[Self::shard_index(key)]
    }

    fn entry_bytes(key: &[u8], value: &StoredValue) -> usize {
        key.len()
            .saturating_add(value.approx_bytes())
            .saturating_add(ENTRY_OVERHEAD)
    }

    fn read_shard(lock: &RwLock<Shard>) -> std::sync::RwLockReadGuard<'_, Shard> {
        lock.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write_shard(lock: &RwLock<Shard>) -> std::sync::RwLockWriteGuard<'_, Shard> {
        lock.write().unwrap_or_else(|e| e.into_inner())
    }

    fn lock_deleted(&self) -> std::sync::MutexGuard<'_, VecDeque<CacheEntry>> {
        self.deleted.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn slam_reject(&self, key: &[u8], now: i64, owner: u32) -> bool {
        if !self.config.slam_defense {
            return false;
        }
        let hash = xxh3_64(key);
        let mut last = self.slam.lock().unwrap_or_else(|e| e.into_inner());
        if last.hash == hash && last.len == key.len() && last.mtime == now && last.owner != owner {
            return true;
        }
        last.hash = hash;
        last.len = key.len();
        last.mtime = now;
        last.owner = owner;
        false
    }

    pub fn store(
        &self,
        key: &[u8],
        value: StoredValue,
        ttl: i64,
        exclusive: bool,
        now: i64,
    ) -> bool {
        let _paused = crate::mem::pause();
        let bytes = Self::entry_bytes(key, &value);
        if bytes > self.config.max_bytes {
            return false;
        }
        if !self.ensure_space(bytes, now) {
            return false;
        }

        let lock = self.shard(key);
        let mut shard = Self::write_shard(lock);
        let entry = LiveEntry {
                value,
                ttl,
                nhits: AtomicI64::new(0),
                ctime: now,
                mtime: AtomicI64::new(now),
                atime: AtomicI64::new(now),
                mem_size: bytes,
        };
        if let Some(existing) = shard.map.get_mut(key) {
            if exclusive && !existing.hard_expired(now) {
                return false;
            }
            self.bytes.fetch_sub(existing.mem_size, Ordering::AcqRel);
            *existing = entry;
        } else {
            self.entries.fetch_add(1, Ordering::AcqRel);
            shard.map.insert(key.into(), entry);
        }
        self.bytes.fetch_add(bytes, Ordering::AcqRel);
        self.inserts.fetch_add(1, Ordering::Relaxed);
        true
    }

    pub fn fetch(&self, key: &[u8], now: i64) -> Option<StoredValue> {
        let _paused = crate::mem::pause();
        let lock = self.shard(key);
        let shard = Self::read_shard(lock);
        let Some(entry) = shard.map.get(key) else {
            self.misses.fetch_add(1, Ordering::Relaxed);
            return None;
        };
        if entry.hard_expired(now) {
            drop(shard);
            self.delete_expired(key, now);
            self.misses.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        entry.nhits.fetch_add(1, Ordering::Relaxed);
        entry.atime.store(now, Ordering::Relaxed);
        self.hits.fetch_add(1, Ordering::Relaxed);
        Some(entry.value.clone())
    }

    pub fn exists(&self, key: &[u8], now: i64) -> bool {
        let _paused = crate::mem::pause();
        let lock = self.shard(key);
        let shard = Self::read_shard(lock);
        match shard.map.get(key) {
            Some(entry) if !entry.hard_expired(now) => true,
            Some(_) => {
                drop(shard);
                self.delete_expired(key, now);
                false
            }
            None => false,
        }
    }

    pub fn delete(&self, key: &[u8], now: i64) -> bool {
        let _paused = crate::mem::pause();
        let lock = self.shard(key);
        let mut shard = Self::write_shard(lock);
        let Some(entry) = shard.map.remove(key) else {
            return false;
        };
        self.release_entry(entry.mem_size);
        drop(shard);
        self.push_deleted(key, entry, now);
        true
    }

    fn delete_expired(&self, key: &[u8], now: i64) {
        let lock = self.shard(key);
        let mut shard = Self::write_shard(lock);
        if let Some(entry) = shard.map.get(key)
            && entry.hard_expired(now)
            && let Some(entry) = shard.map.remove(key)
        {
            self.release_entry(entry.mem_size);
            drop(shard);
            self.push_deleted(key, entry, now);
        }
    }

    fn release_entry(&self, bytes: usize) {
        self.entries.fetch_sub(1, Ordering::AcqRel);
        self.bytes.fetch_sub(bytes, Ordering::AcqRel);
    }

    fn push_deleted(&self, key: &[u8], entry: LiveEntry, now: i64) {
        let mut deleted = self.lock_deleted();
        if self.config.gc_ttl <= 0 {
            return;
        }
        let mut snap = entry.snapshot(key);
        snap.dtime = now;
        snap.ref_count = 0;
        deleted.push_back(snap);
        while deleted.len() > DELETED_CAP {
            deleted.pop_front();
        }
    }

    pub fn clear(&self) {
        let _paused = crate::mem::pause();
        for shard in &self.shards {
            let mut guard = Self::write_shard(shard);
            let mut freed_entries = 0usize;
            let mut freed_bytes = 0usize;
            for entry in guard.map.values() {
                freed_entries += 1;
                freed_bytes = freed_bytes.saturating_add(entry.mem_size);
            }
            guard.map.clear();
            if freed_entries > 0 {
                self.entries.fetch_sub(freed_entries, Ordering::AcqRel);
            }
            if freed_bytes > 0 {
                self.bytes.fetch_sub(freed_bytes, Ordering::AcqRel);
            }
        }
        self.lock_deleted().clear();
    }

    pub fn inc(&self, key: &[u8], step: i64, ttl: i64, now: i64) -> Option<i64> {
        {
            let _paused = crate::mem::pause();
            if let Some(result) = self.try_update_long(key, now, |n| n.wrapping_add(step)) {
                return Some(result);
            }
        }
        if self.exists(key, now) {
            return None;
        }
        let _ = self.store(key, StoredValue::int(0), ttl, true, now);
        let _paused = crate::mem::pause();
        self.try_update_long(key, now, |n| n.wrapping_add(step))
    }

    pub fn cas(&self, key: &[u8], old: i64, new: i64, now: i64) -> bool {
        let _paused = crate::mem::pause();
        let lock = self.shard(key);
        let mut shard = Self::write_shard(lock);
        let Some(entry) = shard.map.get_mut(key) else {
            return false;
        };
        if entry.hard_expired(now) || entry.value.as_int() != Some(old) {
            return false;
        }
        entry.value = StoredValue::int(new);
        entry.mtime.store(now, Ordering::Relaxed);
        true
    }

    fn try_update_long(
        &self,
        key: &[u8],
        now: i64,
        update: impl FnOnce(i64) -> i64,
    ) -> Option<i64> {
        let lock = self.shard(key);
        let mut shard = Self::write_shard(lock);
        let entry = shard.map.get_mut(key)?;
        if entry.hard_expired(now) {
            return None;
        }
        let current = entry.value.as_int()?;
        let next = update(current);
        entry.value = StoredValue::int(next);
        entry.mtime.store(now, Ordering::Relaxed);
        Some(next)
    }

    pub fn key_info(&self, key: &[u8], now: i64) -> Option<CacheEntry> {
        let lock = self.shard(key);
        let shard = Self::read_shard(lock);
        let entry = shard.map.get(key)?;
        if entry.hard_expired(now) {
            return None;
        }
        Some(entry.snapshot(key))
    }

    pub fn snapshot_active(&self, now: i64) -> Vec<CacheEntry> {
        let mut out = Vec::new();
        for shard in &self.shards {
            let guard = Self::read_shard(shard);
            for (key, entry) in &guard.map {
                if !entry.hard_expired(now) {
                    out.push(entry.snapshot(key));
                }
            }
        }
        out
    }

    pub fn snapshot_deleted(&self, now: i64) -> Vec<CacheEntry> {
        let mut deleted = self.lock_deleted();
        if self.config.gc_ttl > 0 {
            deleted.retain(|item| now.saturating_sub(item.dtime) <= self.config.gc_ttl);
        } else {
            deleted.clear();
        }
        deleted.iter().cloned().collect()
    }

    pub fn stats(&self) -> CacheStats {
        CacheStats {
            nslots: self.config.nslots,
            ttl: self.config.ttl,
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            inserts: self.inserts.load(Ordering::Relaxed),
            entries: self.entries.load(Ordering::Relaxed),
            cleanups: self.cleanups.load(Ordering::Relaxed),
            expunges: self.expunges.load(Ordering::Relaxed),
            start_time: self.start_time,
            mem_size: self.bytes.load(Ordering::Relaxed),
            max_bytes: self.config.max_bytes,
        }
    }

    fn ensure_space(&self, needed: usize, now: i64) -> bool {
        let used = self.bytes.load(Ordering::Acquire);
        if used.saturating_add(needed) <= self.config.max_bytes {
            return true;
        }
        self.sweep_expired(now);
        let used = self.bytes.load(Ordering::Acquire);
        if used.saturating_add(needed) <= self.config.max_bytes {
            return true;
        }
        let free = self.config.max_bytes.saturating_sub(used);
        let free_pct = if self.config.max_bytes == 0 {
            0.0
        } else {
            (free as f64) * 100.0 / (self.config.max_bytes as f64)
        };
        if free_pct < self.config.expunge_threshold {
            self.clear();
            self.expunges.fetch_add(1, Ordering::Relaxed);
            return needed <= self.config.max_bytes;
        }
        self.evict_until(needed, now)
    }

    fn sweep_expired(&self, now: i64) {
        let _paused = crate::mem::pause();
        for shard in &self.shards {
            let mut guard = Self::write_shard(shard);
            let mut removed = Vec::new();
            guard.map.retain(|key, entry| {
                if entry.expired(self.config.ttl, now) {
                    removed.push((key.clone(), entry.snapshot(key), entry.mem_size));
                    false
                } else {
                    true
                }
            });
            for (_, _, bytes) in &removed {
                self.release_entry(*bytes);
            }
            drop(guard);
            if self.config.gc_ttl > 0 {
                let mut deleted = self.lock_deleted();
                for (_, mut snap, _) in removed {
                    snap.dtime = now;
                    deleted.push_back(snap);
                    while deleted.len() > DELETED_CAP {
                        deleted.pop_front();
                    }
                }
            }
        }
        self.cleanups.fetch_add(1, Ordering::Relaxed);
    }

    fn evict_until(&self, needed: usize, now: i64) -> bool {
        let _paused = crate::mem::pause();
        let mut idle = 0usize;
        while self.bytes.load(Ordering::Acquire).saturating_add(needed) > self.config.max_bytes {
            let idx = self.evict_cursor.fetch_add(1, Ordering::Relaxed) & (NUM_SHARDS - 1);
            let mut guard = Self::write_shard(&self.shards[idx]);
            let oldest = guard
                .map
                .iter()
                .min_by_key(|(_, entry)| entry.atime.load(Ordering::Relaxed))
                .map(|(key, _)| key.clone());
            let Some(key) = oldest else {
                idle += 1;
                if idle >= NUM_SHARDS {
                    return needed <= self.config.max_bytes;
                }
                continue;
            };
            idle = 0;
            if let Some(entry) = guard.map.remove(key.as_ref()) {
                self.release_entry(entry.mem_size);
                drop(guard);
                self.push_deleted(&key, entry, now);
            }
        }
        true
    }
}

pub struct CacheStats {
    pub nslots: usize,
    pub ttl: i64,
    pub hits: i64,
    pub misses: i64,
    pub inserts: i64,
    pub entries: usize,
    pub cleanups: i64,
    pub expunges: i64,
    pub start_time: i64,
    pub mem_size: usize,
    pub max_bytes: usize,
}

pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn owner_id() -> u32 {
    std::process::id()
}
