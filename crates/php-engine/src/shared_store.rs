//! Cross-worker native shared memory store (`phprs_shared_*`).
//!
//! `Vm` is intentionally `!Send` (`Rc`-based zvals and per-request heaps), so
//! each worker thread owns an isolated PHP request heap. `SharedStore` bridges
//! those worker threads with a 16-shard, `Send + Sync`, zero-serialization
//! immutable value store (`Arc<SharedStore>`) for hot application state:
//! compiled route tables, feature flags, config trees, TTL caches, stampede
//! locks (`add`), atomic counters (`inc`), and optimistic concurrency (`cas`).
//!
//! # Memory Accounting & Isolation
//! - Every store-owned allocation/deallocation (`SharedVal`, shard maps, keys)
//!   runs inside `crate::mem::pause()` so cross-worker memory never skews an
//!   individual worker's `memory_get_usage()` or triggers false `memory_limit`
//!   fatals.
//! - Hydrating a `SharedVal` into a PHP `Zval` runs *outside* `mem::pause()`
//!   so the returned copy belongs strictly to the calling request's `Vm` and
//!   never shares `Rc` pointers across threads.
//! - Objects, resources, and cyclic arrays are rejected cleanly with
//!   `ValueError`.
//!
//! # Differential Parity
//! The `phprs_shared_*` functions are resolved lazily in `Vm::find_function`
//! *only* when `vm.shared_store.is_some()`. Standard `php -n` CLI runs leave
//! `vm.shared_store = None`, keeping `get_loaded_extensions()` and
//! `get_defined_functions()` 100% byte-identical to reference PHP.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use xxhash_rust::xxh3::xxh3_64;

use crate::array::{Key, ZArray};
use crate::constexpr::CExpr;
use crate::func::{BuiltinFn, Func, FuncBody, FuncRef, ParamInfo, acc};
use crate::types::{TypeDecl, mask};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// Number of independent `RwLock` shards (power of two).
pub const NUM_SHARDS: usize = 16;

/// Default maximum entry count across all shards.
pub const DEFAULT_MAX_ENTRIES: usize = 65_536;

/// Default maximum tracked payload bytes across all shards (64 MiB).
pub const DEFAULT_MAX_BYTES: usize = 64 * 1024 * 1024;

/// Maximum recursive array depth accepted into the shared store.
const MAX_NESTING_DEPTH: usize = 256;

/// Fixed accounting overhead per map entry (HashMap bucket + Entry header).
const ENTRY_OVERHEAD: usize = 96;

/// Configuration bounds for [`SharedStore`].
#[derive(Clone, Copy, Debug)]
pub struct SharedStoreConfig {
    pub max_entries: usize,
    pub max_bytes: usize,
}

impl Default for SharedStoreConfig {
    fn default() -> Self {
        Self {
            max_entries: DEFAULT_MAX_ENTRIES,
            max_bytes: DEFAULT_MAX_BYTES,
        }
    }
}

/// Snapshot of runtime statistics for [`SharedStore`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SharedStoreStats {
    pub entries: usize,
    pub bytes: usize,
    pub max_entries: usize,
    pub max_bytes: usize,
    pub hits: u64,
    pub misses: u64,
    pub sets: u64,
    pub evictions: u64,
    pub shards: usize,
}

/// Thread-safe immutable PHP array key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SharedKey {
    Int(i64),
    Str(Arc<[u8]>),
}

impl SharedKey {
    fn approx_bytes(&self) -> usize {
        match self {
            SharedKey::Int(_) => std::mem::size_of::<SharedKey>(),
            SharedKey::Str(s) => std::mem::size_of::<SharedKey>() + 16 + s.len(),
        }
    }
}

/// Thread-safe immutable PHP value stored across worker threads.
///
/// Cloning a `SharedVal` is O(1) (scalar copy or `Arc::clone`), requiring zero
/// serialization or deep copying while held under a shard lock.
#[derive(Clone, Debug)]
pub enum SharedVal {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(Arc<[u8]>),
    /// Packed `0..N` integer-keyed list; hydrates via `ZArray::from_list` with
    /// zero hashing.
    List(Arc<[SharedVal]>),
    /// Insertion-ordered associative array.
    Map(Arc<[(SharedKey, SharedVal)]>),
}

impl SharedVal {
    /// Strict PHP `===` equality between two shared values.
    ///
    /// `from_zval` canonicalizes all sequential `0..N` arrays to `List`, so
    /// two structurally identical PHP arrays always share the same variant.
    pub fn strict_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (SharedVal::Null, SharedVal::Null) => true,
            (SharedVal::Bool(a), SharedVal::Bool(b)) => a == b,
            (SharedVal::Int(a), SharedVal::Int(b)) => a == b,
            (SharedVal::Float(a), SharedVal::Float(b)) => a == b,
            (SharedVal::Str(a), SharedVal::Str(b)) => a.as_ref() == b.as_ref(),
            (SharedVal::List(a), SharedVal::List(b)) => {
                a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.strict_eq(y))
            }
            (SharedVal::Map(a), SharedVal::Map(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .zip(b.iter())
                        .all(|((ka, va), (kb, vb))| ka == kb && va.strict_eq(vb))
            }
            _ => false,
        }
    }

    /// Approximate heap footprint in bytes for bounded memory accounting.
    pub fn approx_bytes(&self) -> usize {
        let mut total = std::mem::size_of::<SharedVal>();
        match self {
            SharedVal::Null | SharedVal::Bool(_) | SharedVal::Int(_) | SharedVal::Float(_) => {}
            SharedVal::Str(s) => total = total.saturating_add(16 + s.len()),
            SharedVal::List(items) => {
                total = total.saturating_add(16);
                for item in items.iter() {
                    total = total.saturating_add(item.approx_bytes());
                }
            }
            SharedVal::Map(entries) => {
                total = total.saturating_add(16);
                for (k, v) in entries.iter() {
                    total = total
                        .saturating_add(k.approx_bytes())
                        .saturating_add(v.approx_bytes());
                }
            }
        }
        total
    }

    /// Convert a request-scoped `Zval` into a thread-safe `SharedVal`.
    ///
    /// Runs under `mem::pause()` so store-owned allocations do not bill the
    /// calling request's `memory_limit`.
    pub fn from_zval(v: &Zval) -> Result<Self, &'static str> {
        let _paused = crate::mem::pause();
        let mut visited = Vec::new();
        from_zval_inner(v, &mut visited, 0)
    }

    /// Materialize a fresh request-scoped `Zval` owned by the calling thread.
    ///
    /// Intentionally runs *outside* `mem::pause()` so the request's allocator
    /// tracks the returned PHP value symmetrically with its drop.
    pub fn to_zval(&self) -> Zval {
        match self {
            SharedVal::Null => Zval::Null,
            SharedVal::Bool(b) => Zval::Bool(*b),
            SharedVal::Int(i) => Zval::Long(*i),
            SharedVal::Float(f) => Zval::Double(*f),
            SharedVal::Str(s) => Zval::Str(ZStr::from_slice(s)),
            SharedVal::List(items) => {
                let vals: Vec<Zval> = items.iter().map(SharedVal::to_zval).collect();
                Zval::arr(ZArray::from_list(vals))
            }
            SharedVal::Map(entries) => {
                let mut a = ZArray::with_capacity(entries.len());
                for (k, v) in entries.iter() {
                    let key = match k {
                        SharedKey::Int(i) => Key::Int(*i),
                        SharedKey::Str(s) => Key::Str(ZStr::from_slice(s)),
                    };
                    a.set(key, v.to_zval());
                }
                Zval::arr(a)
            }
        }
    }
}

fn from_zval_inner(
    v: &Zval,
    visited: &mut Vec<*const ZArray>,
    depth: usize,
) -> Result<SharedVal, &'static str> {
    if depth > MAX_NESTING_DEPTH {
        return Err("maximum nesting depth exceeded for shared memory value");
    }
    match v {
        Zval::Undef | Zval::Null => Ok(SharedVal::Null),
        Zval::Bool(b) => Ok(SharedVal::Bool(*b)),
        Zval::Long(i) => Ok(SharedVal::Int(*i)),
        Zval::Double(f) => Ok(SharedVal::Float(*f)),
        Zval::Str(s) => Ok(SharedVal::Str(Arc::from(s.as_bytes()))),
        Zval::Ref(r) => {
            let inner = r.borrow();
            from_zval_inner(&inner, visited, depth)
        }
        Zval::Arr(rc) => {
            let ptr = crate::array::ArrayHandle::as_ptr(rc);
            if visited.contains(&ptr) {
                return Err("circular array references cannot be stored in shared memory");
            }
            visited.push(ptr);
            let res = convert_array(rc, visited, depth + 1);
            visited.pop();
            res
        }
        Zval::Obj(_) => Err("objects cannot be stored in shared memory"),
        Zval::Resource(_) => Err("resources cannot be stored in shared memory"),
        Zval::Indirect(_) => Err("unsupported value type for shared memory"),
    }
}

fn convert_array(
    arr: &ZArray,
    visited: &mut Vec<*const ZArray>,
    depth: usize,
) -> Result<SharedVal, &'static str> {
    let mut is_list = true;
    let mut expected_idx: i64 = 0;
    for (k, _) in arr.iter() {
        match &*k {
            Key::Int(i) if *i == expected_idx => {
                expected_idx = expected_idx.wrapping_add(1);
            }
            _ => {
                is_list = false;
                break;
            }
        }
    }
    if is_list {
        let mut vals = Vec::with_capacity(arr.len());
        for (_, v) in arr.iter() {
            vals.push(from_zval_inner(&v, visited, depth)?);
        }
        Ok(SharedVal::List(Arc::from(vals)))
    } else {
        let mut entries = Vec::with_capacity(arr.len());
        for (k, v) in arr.iter() {
            let sk = match &*k {
                Key::Int(i) => SharedKey::Int(*i),
                Key::Str(s) => SharedKey::Str(Arc::from(s.as_bytes())),
            };
            entries.push((sk, from_zval_inner(&v, visited, depth)?));
        }
        Ok(SharedVal::Map(Arc::from(entries)))
    }
}

struct Entry {
    val: SharedVal,
    bytes: usize,
    expires_at: Option<Instant>,
}

impl Entry {
    #[inline]
    fn is_expired(&self, now: Instant) -> bool {
        self.expires_at.is_some_and(|dl| now >= dl)
    }
}

struct Shard {
    map: HashMap<Box<[u8]>, Entry>,
}

impl Shard {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
        }
    }

    /// Evict all expired entries in this shard, returning `(evicted_count, freed_bytes)`.
    fn sweep_expired(&mut self, now: Instant) -> (usize, usize) {
        let mut evicted = 0usize;
        let mut freed_bytes = 0usize;
        self.map.retain(|_, entry| {
            if entry.is_expired(now) {
                evicted += 1;
                freed_bytes = freed_bytes.saturating_add(entry.bytes);
                false
            } else {
                true
            }
        });
        (evicted, freed_bytes)
    }
}

/// Process-wide sharded concurrent key-value store shared across worker threads.
pub struct SharedStore {
    config: SharedStoreConfig,
    shards: [RwLock<Shard>; NUM_SHARDS],
    entries: AtomicUsize,
    bytes: AtomicUsize,
    hits: AtomicU64,
    misses: AtomicU64,
    sets: AtomicU64,
    evictions: AtomicU64,
}

impl Drop for SharedStore {
    fn drop(&mut self) {
        let _paused = crate::mem::pause();
        for shard in &self.shards {
            if let Ok(mut guard) = shard.write() {
                guard.map.clear();
            }
        }
    }
}

impl SharedStore {
    pub fn new(config: SharedStoreConfig) -> Self {
        let _paused = crate::mem::pause();
        Self {
            config,
            shards: std::array::from_fn(|_| RwLock::new(Shard::new())),
            entries: AtomicUsize::new(0),
            bytes: AtomicUsize::new(0),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            sets: AtomicU64::new(0),
            evictions: AtomicU64::new(0),
        }
    }

    pub fn with_default_config() -> Self {
        Self::new(SharedStoreConfig::default())
    }

    #[inline]
    fn shard_for(&self, key: &[u8]) -> &RwLock<Shard> {
        let idx = (xxh3_64(key) as usize) & (NUM_SHARDS - 1);
        &self.shards[idx]
    }

    #[inline]
    fn entry_bytes(key: &[u8], val: &SharedVal) -> usize {
        key.len()
            .saturating_add(val.approx_bytes())
            .saturating_add(ENTRY_OVERHEAD)
    }

    #[inline]
    fn deadline(now: Instant, ttl_ms: u64) -> Option<Instant> {
        if ttl_ms == 0 {
            None
        } else {
            now.checked_add(Duration::from_millis(ttl_ms))
        }
    }

    /// Atomically reserve `(add_entries, add_bytes)` within configured limits.
    fn try_reserve(&self, add_entries: usize, add_bytes: usize) -> bool {
        if add_entries > 0 {
            let res = self
                .entries
                .try_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                    let next = cur.checked_add(add_entries)?;
                    (next <= self.config.max_entries).then_some(next)
                });
            if res.is_err() {
                return false;
            }
        }
        if add_bytes > 0 {
            let res = self
                .bytes
                .try_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                    let next = cur.checked_add(add_bytes)?;
                    (next <= self.config.max_bytes).then_some(next)
                });
            if res.is_err() {
                if add_entries > 0 {
                    self.entries.fetch_sub(add_entries, Ordering::AcqRel);
                }
                return false;
            }
        }
        true
    }

    fn release_accounting(&self, removed_entries: usize, freed_bytes: usize) {
        if removed_entries > 0 {
            self.entries.fetch_sub(removed_entries, Ordering::AcqRel);
        }
        if freed_bytes > 0 {
            self.bytes.fetch_sub(freed_bytes, Ordering::AcqRel);
        }
    }

    /// Reserve capacity, sweeping expired entries in `shard` once if full.
    fn try_reserve_or_sweep(
        &self,
        shard: &mut Shard,
        now: Instant,
        add_entries: usize,
        add_bytes: usize,
    ) -> bool {
        if self.try_reserve(add_entries, add_bytes) {
            return true;
        }
        let (evicted, freed) = shard.sweep_expired(now);
        if evicted > 0 {
            self.release_accounting(evicted, freed);
            self.evictions.fetch_add(evicted as u64, Ordering::Relaxed);
            return self.try_reserve(add_entries, add_bytes);
        }
        false
    }

    /// Fetch a value by key (lock-free shared read lock on the common path).
    pub fn get(&self, key: &[u8]) -> Option<SharedVal> {
        let now = Instant::now();
        let shard = self.shard_for(key);
        let expired = {
            let guard = shard.read().unwrap_or_else(|e| e.into_inner());
            match guard.map.get(key) {
                Some(entry) if !entry.is_expired(now) => {
                    self.hits.fetch_add(1, Ordering::Relaxed);
                    return Some(entry.val.clone());
                }
                Some(_) => true,
                None => {
                    self.misses.fetch_add(1, Ordering::Relaxed);
                    return None;
                }
            }
        };
        if expired {
            let _paused = crate::mem::pause();
            let mut guard = shard.write().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.map.get(key) {
                if !entry.is_expired(now) {
                    self.hits.fetch_add(1, Ordering::Relaxed);
                    return Some(entry.val.clone());
                }
                let removed = guard.map.remove(key).unwrap();
                self.release_accounting(1, removed.bytes);
                self.evictions.fetch_add(1, Ordering::Relaxed);
            }
        }
        self.misses.fetch_add(1, Ordering::Relaxed);
        None
    }

    /// Check whether a live (non-expired) key exists.
    pub fn has(&self, key: &[u8]) -> bool {
        let now = Instant::now();
        let shard = self.shard_for(key);
        let expired = {
            let guard = shard.read().unwrap_or_else(|e| e.into_inner());
            match guard.map.get(key) {
                Some(entry) if !entry.is_expired(now) => return true,
                Some(_) => true,
                None => return false,
            }
        };
        if expired {
            let _paused = crate::mem::pause();
            let mut guard = shard.write().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.map.get(key) {
                if !entry.is_expired(now) {
                    return true;
                }
                let removed = guard.map.remove(key).unwrap();
                self.release_accounting(1, removed.bytes);
                self.evictions.fetch_add(1, Ordering::Relaxed);
            }
        }
        false
    }

    /// Unconditionally store or overwrite `key` with optional TTL in milliseconds.
    pub fn set(&self, key: &[u8], val: SharedVal, ttl_ms: u64) -> bool {
        let _paused = crate::mem::pause();
        let now = Instant::now();
        let new_bytes = Self::entry_bytes(key, &val);
        let expires_at = Self::deadline(now, ttl_ms);
        let shard = self.shard_for(key);
        let mut guard = shard.write().unwrap_or_else(|e| e.into_inner());

        if let Some(existing) = guard.map.get(key) {
            if existing.is_expired(now) {
                let removed = guard.map.remove(key).unwrap();
                self.release_accounting(1, removed.bytes);
                self.evictions.fetch_add(1, Ordering::Relaxed);
            } else {
                let old_bytes = existing.bytes;
                if new_bytes > old_bytes {
                    let extra = new_bytes - old_bytes;
                    if !self.try_reserve_or_sweep(&mut guard, now, 0, extra) {
                        return false;
                    }
                } else if old_bytes > new_bytes {
                    self.release_accounting(0, old_bytes - new_bytes);
                }
                let slot = guard.map.get_mut(key).expect("live key must stay in shard");
                *slot = Entry {
                    val,
                    bytes: new_bytes,
                    expires_at,
                };
                self.sets.fetch_add(1, Ordering::Relaxed);
                return true;
            }
        }

        if !self.try_reserve_or_sweep(&mut guard, now, 1, new_bytes) {
            return false;
        }
        guard.map.insert(
            Box::from(key),
            Entry {
                val,
                bytes: new_bytes,
                expires_at,
            },
        );
        self.sets.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// Atomically insert `key` only if it does not exist or has expired.
    /// Ideal for cross-worker cache stampede locks and one-time initialization.
    pub fn add(&self, key: &[u8], val: SharedVal, ttl_ms: u64) -> bool {
        let _paused = crate::mem::pause();
        let now = Instant::now();
        let new_bytes = Self::entry_bytes(key, &val);
        let expires_at = Self::deadline(now, ttl_ms);
        let shard = self.shard_for(key);
        let mut guard = shard.write().unwrap_or_else(|e| e.into_inner());

        if let Some(existing) = guard.map.get(key) {
            if !existing.is_expired(now) {
                return false;
            }
            let removed = guard.map.remove(key).unwrap();
            self.release_accounting(1, removed.bytes);
            self.evictions.fetch_add(1, Ordering::Relaxed);
        }

        if !self.try_reserve_or_sweep(&mut guard, now, 1, new_bytes) {
            return false;
        }
        guard.map.insert(
            Box::from(key),
            Entry {
                val,
                bytes: new_bytes,
                expires_at,
            },
        );
        self.sets.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// Delete `key`. Returns `true` if a live (non-expired) entry was removed.
    pub fn delete(&self, key: &[u8]) -> bool {
        let _paused = crate::mem::pause();
        let now = Instant::now();
        let shard = self.shard_for(key);
        let mut guard = shard.write().unwrap_or_else(|e| e.into_inner());
        let Some(removed) = guard.map.remove(key) else {
            return false;
        };
        self.release_accounting(1, removed.bytes);
        if removed.is_expired(now) {
            self.evictions.fetch_add(1, Ordering::Relaxed);
            false
        } else {
            true
        }
    }

    /// Atomically increment (or decrement) an integer counter.
    ///
    /// If `key` is absent or expired, initializes it to `delta` with `ttl_ms`.
    /// If `key` exists and is live:
    /// - Returns `Err` if its value is not an integer or overflows `i64`.
    /// - Refreshes TTL only when `ttl_ms > 0`; preserves existing TTL when `ttl_ms == 0`.
    pub fn inc(&self, key: &[u8], delta: i64, ttl_ms: u64) -> Result<i64, &'static str> {
        let _paused = crate::mem::pause();
        let now = Instant::now();
        let shard = self.shard_for(key);
        let mut guard = shard.write().unwrap_or_else(|e| e.into_inner());

        if let Some(existing) = guard.map.get_mut(key) {
            if !existing.is_expired(now) {
                let SharedVal::Int(cur) = existing.val else {
                    return Err("existing shared value is not an integer");
                };
                let next = cur.checked_add(delta).ok_or("shared counter overflow")?;
                existing.val = SharedVal::Int(next);
                if ttl_ms > 0 {
                    existing.expires_at = Self::deadline(now, ttl_ms);
                }
                self.sets.fetch_add(1, Ordering::Relaxed);
                return Ok(next);
            }
            let removed = guard.map.remove(key).unwrap();
            self.release_accounting(1, removed.bytes);
            self.evictions.fetch_add(1, Ordering::Relaxed);
        }

        let val = SharedVal::Int(delta);
        let new_bytes = Self::entry_bytes(key, &val);
        if !self.try_reserve_or_sweep(&mut guard, now, 1, new_bytes) {
            return Err("shared store capacity exceeded");
        }
        guard.map.insert(
            Box::from(key),
            Entry {
                val,
                bytes: new_bytes,
                expires_at: Self::deadline(now, ttl_ms),
            },
        );
        self.sets.fetch_add(1, Ordering::Relaxed);
        Ok(delta)
    }

    /// Atomic compare-and-swap: replaces `key` with `new_val` only if the
    /// current live value is strictly equal (`===`) to `expected`.
    pub fn cas(&self, key: &[u8], expected: &SharedVal, new_val: SharedVal, ttl_ms: u64) -> bool {
        let _paused = crate::mem::pause();
        let now = Instant::now();
        let shard = self.shard_for(key);
        let mut guard = shard.write().unwrap_or_else(|e| e.into_inner());

        let Some(existing) = guard.map.get(key) else {
            return false;
        };
        if existing.is_expired(now) {
            let removed = guard.map.remove(key).unwrap();
            self.release_accounting(1, removed.bytes);
            self.evictions.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        if !existing.val.strict_eq(expected) {
            return false;
        }

        let old_bytes = existing.bytes;
        let new_bytes = Self::entry_bytes(key, &new_val);
        let expires_at = if ttl_ms > 0 {
            Self::deadline(now, ttl_ms)
        } else {
            existing.expires_at
        };

        if new_bytes > old_bytes {
            if !self.try_reserve_or_sweep(&mut guard, now, 0, new_bytes - old_bytes) {
                return false;
            }
        } else if old_bytes > new_bytes {
            self.release_accounting(0, old_bytes - new_bytes);
        }
        if let Some(slot) = guard.map.get_mut(key) {
            *slot = Entry {
                val: new_val,
                bytes: new_bytes,
                expires_at,
            };
            self.sets.fetch_add(1, Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    /// Return all live keys matching `prefix` (empty prefix returns all live keys).
    pub fn keys(&self, prefix: &[u8]) -> Vec<Box<[u8]>> {
        let _paused = crate::mem::pause();
        let now = Instant::now();
        let mut out = Vec::new();
        for shard in &self.shards {
            let guard = shard.read().unwrap_or_else(|e| e.into_inner());
            for (k, entry) in &guard.map {
                if !entry.is_expired(now) && k.starts_with(prefix) {
                    out.push(k.clone());
                }
            }
        }
        out
    }

    /// Remove all entries across all shards. Returns the number of entries cleared.
    pub fn clear(&self) -> usize {
        let _paused = crate::mem::pause();
        let mut removed_entries = 0usize;
        let mut freed_bytes = 0usize;
        for shard in &self.shards {
            let mut guard = shard.write().unwrap_or_else(|e| e.into_inner());
            for (_, entry) in guard.map.drain() {
                removed_entries += 1;
                freed_bytes = freed_bytes.saturating_add(entry.bytes);
            }
        }
        self.release_accounting(removed_entries, freed_bytes);
        removed_entries
    }

    /// Snapshot current store metrics.
    pub fn stats(&self) -> SharedStoreStats {
        SharedStoreStats {
            entries: self.entries.load(Ordering::Relaxed),
            bytes: self.bytes.load(Ordering::Relaxed),
            max_entries: self.config.max_entries,
            max_bytes: self.config.max_bytes,
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            sets: self.sets.load(Ordering::Relaxed),
            evictions: self.evictions.load(Ordering::Relaxed),
            shards: NUM_SHARDS,
        }
    }
}

// ============================================================================
// PHP Builtin Surface (`phprs_shared_*`)
// ============================================================================

/// Fast O(1) check used by `CompileEnv::function_exists` / `function_is_builtin`.
pub fn is_shared_fn(lcname: &[u8]) -> bool {
    matches!(
        lcname,
        b"phprs_shared_set"
            | b"phprs_shared_add"
            | b"phprs_shared_get"
            | b"phprs_shared_has"
            | b"phprs_shared_delete"
            | b"phprs_shared_inc"
            | b"phprs_shared_cas"
            | b"phprs_shared_keys"
            | b"phprs_shared_clear"
            | b"phprs_shared_stats"
    )
}

fn param_req(name: &str, ty: Option<TypeDecl>) -> ParamInfo {
    let mut p = ParamInfo::new(name);
    p.ty = ty;
    p
}

fn param_opt(name: &str, ty: Option<TypeDecl>, default: CExpr, text: &str) -> ParamInfo {
    let mut p = ParamInfo::new(name);
    p.ty = ty;
    p.default = Some(default);
    p.default_text = Some(text.to_string());
    p
}

fn build_func(
    name: &'static [u8],
    params: Vec<ParamInfo>,
    required: u32,
    ret_type: Option<TypeDecl>,
    handler: BuiltinFn,
) -> FuncRef {
    let flags = acc::USER_ARG_INFO
        | if ret_type.is_some() {
            acc::HAS_RETURN_TYPE
        } else {
            0
        };
    FuncRef::new(Func {
        name: ZStr::from_slice(name),
        scope: None,
        flags,
        params,
        required,
        ret_type,
        body: FuncBody::Builtin(handler),
        attrs: Vec::new(),
        doc: None,
        line_start: 0,
        line_end: 0,
        trait_scope: None,
        hook: None,
        statics: Default::default(),
    })
}

/// Materialize a `phprs_shared_*` `Func` with full parameter names, types,
/// defaults, and return types (supporting named args & Reflection).
pub fn make_shared_func(lcname: &[u8]) -> Option<FuncRef> {
    let str_t = Some(TypeDecl::simple(mask::STRING));
    let int_t = Some(TypeDecl::simple(mask::LONG));
    let bool_t = Some(TypeDecl::simple(mask::BOOL));
    let arr_t = Some(TypeDecl::simple(mask::ARRAY));
    let mixed_t = Some(TypeDecl::simple(mask::MIXED));
    let int_false_t = Some(TypeDecl::simple(mask::LONG | mask::FALSE));

    match lcname {
        b"phprs_shared_set" => Some(build_func(
            b"phprs_shared_set",
            vec![
                param_req("key", str_t),
                param_req("value", mixed_t),
                param_opt("ttl_ms", int_t, CExpr::Lit(Zval::Long(0)), "0"),
            ],
            2,
            bool_t,
            fn_shared_set,
        )),
        b"phprs_shared_add" => Some(build_func(
            b"phprs_shared_add",
            vec![
                param_req("key", str_t),
                param_req("value", mixed_t),
                param_opt("ttl_ms", int_t, CExpr::Lit(Zval::Long(0)), "0"),
            ],
            2,
            bool_t,
            fn_shared_add,
        )),
        b"phprs_shared_get" => Some(build_func(
            b"phprs_shared_get",
            vec![
                param_req("key", str_t),
                param_opt("default", mixed_t.clone(), CExpr::Lit(Zval::Null), "null"),
            ],
            1,
            mixed_t,
            fn_shared_get,
        )),
        b"phprs_shared_has" => Some(build_func(
            b"phprs_shared_has",
            vec![param_req("key", str_t)],
            1,
            bool_t,
            fn_shared_has,
        )),
        b"phprs_shared_delete" => Some(build_func(
            b"phprs_shared_delete",
            vec![param_req("key", str_t)],
            1,
            bool_t,
            fn_shared_delete,
        )),
        b"phprs_shared_inc" => Some(build_func(
            b"phprs_shared_inc",
            vec![
                param_req("key", str_t),
                param_opt("delta", int_t.clone(), CExpr::Lit(Zval::Long(1)), "1"),
                param_opt("ttl_ms", int_t, CExpr::Lit(Zval::Long(0)), "0"),
            ],
            1,
            int_false_t,
            fn_shared_inc,
        )),
        b"phprs_shared_cas" => Some(build_func(
            b"phprs_shared_cas",
            vec![
                param_req("key", str_t),
                param_req("expected", mixed_t.clone()),
                param_req("new_value", mixed_t),
                param_opt("ttl_ms", int_t, CExpr::Lit(Zval::Long(0)), "0"),
            ],
            3,
            bool_t,
            fn_shared_cas,
        )),
        b"phprs_shared_keys" => Some(build_func(
            b"phprs_shared_keys",
            vec![param_opt(
                "prefix",
                str_t,
                CExpr::Lit(Zval::Str(ZStr::empty())),
                "''",
            )],
            0,
            arr_t,
            fn_shared_keys,
        )),
        b"phprs_shared_clear" => Some(build_func(
            b"phprs_shared_clear",
            vec![],
            0,
            int_t,
            fn_shared_clear,
        )),
        b"phprs_shared_stats" => Some(build_func(
            b"phprs_shared_stats",
            vec![],
            0,
            arr_t,
            fn_shared_stats,
        )),
        _ => None,
    }
}

fn require_store(vm: &mut Vm) -> Option<Arc<SharedStore>> {
    match &vm.shared_store {
        Some(s) => Some(s.clone()),
        None => {
            vm.throw_error(
                "RuntimeException",
                "Shared memory store is not enabled for this VM",
            );
            None
        }
    }
}

fn parse_ttl_arg(
    vm: &mut Vm,
    args: &crate::args::Arguments,
    idx: usize,
    argno: usize,
) -> Option<u64> {
    let raw = match args.get(idx).as_deref() {
        Some(Zval::Long(n)) => *n,
        Some(v) => match v.deref() {
            Zval::Long(n) => n,
            Zval::Undef | Zval::Null => 0,
            other => crate::vm::ops::to_long(&other),
        },
        None => 0,
    };
    if raw < 0 {
        vm.arg_value_error(argno, "must be greater than or equal to 0");
        return None;
    }
    Some(raw as u64)
}

fn key_bytes(vm: &mut Vm, args: &crate::args::Arguments, idx: usize) -> Vec<u8> {
    match args.get(idx).as_deref() {
        Some(Zval::Str(s)) => s.as_bytes().to_vec(),
        Some(v) => vm.zval_to_bytes_silent(&v.deref()),
        None => Vec::new(),
    }
}

fn fn_shared_set(vm: &mut Vm, args: &mut crate::args::Arguments) -> Zval {
    let Some(store) = require_store(vm) else {
        return Zval::Bool(false);
    };
    let Some(ttl_ms) = parse_ttl_arg(vm, args, 2, 3) else {
        return Zval::Bool(false);
    };
    let key = key_bytes(vm, args, 0);
    let val = match SharedVal::from_zval(&crate::builtins::arg(args, 1)) {
        Ok(v) => v,
        Err(msg) => {
            vm.arg_value_error(2, msg);
            return Zval::Bool(false);
        }
    };
    Zval::Bool(store.set(&key, val, ttl_ms))
}

fn fn_shared_add(vm: &mut Vm, args: &mut crate::args::Arguments) -> Zval {
    let Some(store) = require_store(vm) else {
        return Zval::Bool(false);
    };
    let Some(ttl_ms) = parse_ttl_arg(vm, args, 2, 3) else {
        return Zval::Bool(false);
    };
    let key = key_bytes(vm, args, 0);
    let val = match SharedVal::from_zval(&crate::builtins::arg(args, 1)) {
        Ok(v) => v,
        Err(msg) => {
            vm.arg_value_error(2, msg);
            return Zval::Bool(false);
        }
    };
    Zval::Bool(store.add(&key, val, ttl_ms))
}

fn fn_shared_get(vm: &mut Vm, args: &mut crate::args::Arguments) -> Zval {
    let Some(store) = require_store(vm) else {
        return Zval::Null;
    };
    let key = key_bytes(vm, args, 0);
    match store.get(&key) {
        Some(val) => {
            let zv = val.to_zval();
            // Drop the temporary SharedVal under mem::pause() in case concurrent
            // eviction left this handle as the final Arc owner.
            {
                let _paused = crate::mem::pause();
                drop(val);
            }
            zv
        }
        None => match args.get(1).as_deref() {
            Some(v) => {
                let d = v.deref();
                if d.is_undef() { Zval::Null } else { d }
            }
            None => Zval::Null,
        },
    }
}

fn fn_shared_has(vm: &mut Vm, args: &mut crate::args::Arguments) -> Zval {
    let Some(store) = require_store(vm) else {
        return Zval::Bool(false);
    };
    let key = key_bytes(vm, args, 0);
    Zval::Bool(store.has(&key))
}

fn fn_shared_delete(vm: &mut Vm, args: &mut crate::args::Arguments) -> Zval {
    let Some(store) = require_store(vm) else {
        return Zval::Bool(false);
    };
    let key = key_bytes(vm, args, 0);
    Zval::Bool(store.delete(&key))
}

fn fn_shared_inc(vm: &mut Vm, args: &mut crate::args::Arguments) -> Zval {
    let Some(store) = require_store(vm) else {
        return Zval::Bool(false);
    };
    let key = key_bytes(vm, args, 0);
    let delta = match args.get(1).as_deref() {
        Some(Zval::Long(n)) => *n,
        Some(v) => match v.deref() {
            Zval::Long(n) => n,
            Zval::Undef | Zval::Null => 1,
            other => crate::vm::ops::to_long(&other),
        },
        None => 1,
    };
    let Some(ttl_ms) = parse_ttl_arg(vm, args, 2, 3) else {
        return Zval::Bool(false);
    };
    match store.inc(&key, delta, ttl_ms) {
        Ok(next) => Zval::Long(next),
        Err(_) => Zval::Bool(false),
    }
}

fn fn_shared_cas(vm: &mut Vm, args: &mut crate::args::Arguments) -> Zval {
    let Some(store) = require_store(vm) else {
        return Zval::Bool(false);
    };
    let Some(ttl_ms) = parse_ttl_arg(vm, args, 3, 4) else {
        return Zval::Bool(false);
    };
    let key = key_bytes(vm, args, 0);
    let expected = match SharedVal::from_zval(&crate::builtins::arg(args, 1)) {
        Ok(v) => v,
        Err(msg) => {
            vm.arg_value_error(2, msg);
            return Zval::Bool(false);
        }
    };
    let new_val = match SharedVal::from_zval(&crate::builtins::arg(args, 2)) {
        Ok(v) => v,
        Err(msg) => {
            {
                let _paused = crate::mem::pause();
                drop(expected);
            }
            vm.arg_value_error(3, msg);
            return Zval::Bool(false);
        }
    };
    let ok = store.cas(&key, &expected, new_val, ttl_ms);
    {
        let _paused = crate::mem::pause();
        drop(expected);
    }
    Zval::Bool(ok)
}

fn fn_shared_keys(vm: &mut Vm, args: &mut crate::args::Arguments) -> Zval {
    let Some(store) = require_store(vm) else {
        return Zval::new_arr();
    };
    let prefix = if args.is_empty() {
        Vec::new()
    } else {
        key_bytes(vm, args, 0)
    };
    let raw_keys = store.keys(&prefix);
    let vals: Vec<Zval> = raw_keys
        .iter()
        .map(|k| Zval::Str(ZStr::from_slice(k)))
        .collect();
    {
        let _paused = crate::mem::pause();
        drop(raw_keys);
    }
    Zval::arr(ZArray::from_list(vals))
}

fn fn_shared_clear(vm: &mut Vm, _args: &mut crate::args::Arguments) -> Zval {
    let Some(store) = require_store(vm) else {
        return Zval::Long(0);
    };
    Zval::Long(store.clear() as i64)
}

fn fn_shared_stats(vm: &mut Vm, _args: &mut crate::args::Arguments) -> Zval {
    let Some(store) = require_store(vm) else {
        return Zval::new_arr();
    };
    let st = store.stats();
    let mut a = ZArray::with_capacity(9);
    a.set(Key::from("entries"), Zval::Long(st.entries as i64));
    a.set(Key::from("bytes"), Zval::Long(st.bytes as i64));
    a.set(Key::from("max_entries"), Zval::Long(st.max_entries as i64));
    a.set(Key::from("max_bytes"), Zval::Long(st.max_bytes as i64));
    a.set(Key::from("hits"), Zval::Long(st.hits as i64));
    a.set(Key::from("misses"), Zval::Long(st.misses as i64));
    a.set(Key::from("sets"), Zval::Long(st.sets as i64));
    a.set(Key::from("evictions"), Zval::Long(st.evictions as i64));
    a.set(Key::from("shards"), Zval::Long(st.shards as i64));
    Zval::arr(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_crud_ttl_cas_inc() {
        let store = SharedStore::with_default_config();
        assert!(!store.has(b"k"));
        assert!(store.set(b"k", SharedVal::Int(10), 0));
        assert!(store.has(b"k"));
        assert!(matches!(store.get(b"k"), Some(SharedVal::Int(10))));

        // add fails when live
        assert!(!store.add(b"k", SharedVal::Int(20), 0));
        // inc updates atomically
        assert_eq!(store.inc(b"k", 5, 0), Ok(15));
        assert_eq!(store.inc(b"k", -3, 0), Ok(12));
        // cas succeeds only on exact match
        assert!(!store.cas(b"k", &SharedVal::Int(10), SharedVal::Int(99), 0));
        assert!(store.cas(b"k", &SharedVal::Int(12), SharedVal::Int(99), 0));
        assert!(matches!(store.get(b"k"), Some(SharedVal::Int(99))));

        // delete returns true once, then false
        assert!(store.delete(b"k"));
        assert!(!store.delete(b"k"));

        // TTL expiry
        assert!(store.set(b"tmp", SharedVal::Str(Arc::from(&b"hi"[..])), 30));
        assert!(store.has(b"tmp"));
        std::thread::sleep(Duration::from_millis(45));
        assert!(!store.has(b"tmp"));
        assert!(store.get(b"tmp").is_none());
        // add succeeds after expiry
        assert!(store.add(b"tmp", SharedVal::Bool(true), 0));
        assert!(matches!(store.get(b"tmp"), Some(SharedVal::Bool(true))));

        let st = store.stats();
        assert_eq!(st.entries, 1);
        assert!(st.evictions >= 1);
        assert_eq!(store.clear(), 1);
        assert_eq!(store.stats().entries, 0);
        assert_eq!(store.stats().bytes, 0);
    }

    #[test]
    fn capacity_bounds_enforced() {
        let store = SharedStore::new(SharedStoreConfig {
            max_entries: 2,
            max_bytes: 1024,
        });
        assert!(store.set(b"a", SharedVal::Int(1), 0));
        assert!(store.set(b"b", SharedVal::Int(2), 0));
        assert!(!store.set(b"c", SharedVal::Int(3), 0));
        // Overwriting existing key still works within byte budget.
        assert!(store.set(b"a", SharedVal::Int(10), 0));
        assert_eq!(store.stats().entries, 2);
    }
}
