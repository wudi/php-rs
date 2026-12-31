//! `APCUIterator` over live cache entries.

use std::collections::HashSet;
use std::rc::Rc;

use crate::array::{Key, ZArray};
use crate::builtins::pcre::{self, Pce};
use crate::object::NativeData;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::store::CacheEntry;
use super::value::thaw;
use super::{
    APC_ITER_ALL, APC_LIST_ACTIVE, APC_LIST_DELETED, cache_now, current_cache, is_enabled,
};

pub const APC_ITER_TYPE: i64 = 1 << 0;
pub const APC_ITER_KEY: i64 = 1 << 1;
pub const APC_ITER_VALUE: i64 = 1 << 2;
pub const APC_ITER_NUM_HITS: i64 = 1 << 3;
pub const APC_ITER_MTIME: i64 = 1 << 4;
pub const APC_ITER_CTIME: i64 = 1 << 5;
pub const APC_ITER_DTIME: i64 = 1 << 6;
pub const APC_ITER_ATIME: i64 = 1 << 7;
pub const APC_ITER_REFCOUNT: i64 = 1 << 8;
pub const APC_ITER_MEM_SIZE: i64 = 1 << 9;
pub const APC_ITER_TTL: i64 = 1 << 10;
pub const APC_ITER_NONE: i64 = 0;

pub struct IterState {
    pub initialized: bool,
    format: i64,
    list: i64,
    regex: Option<Rc<Pce>>,
    keys: Option<HashSet<Vec<u8>>>,
    items: Vec<IterItem>,
    index: usize,
    loaded: bool,
    totals_ready: bool,
    hits: i64,
    size: i64,
    count: i64,
}

struct IterItem {
    key: ZStr,
    current: Zval,
}

impl NativeData for IterState {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        for item in &self.items {
            visit(&item.current);
        }
    }
}

impl IterState {
    fn new() -> Self {
        Self {
            initialized: false,
            format: APC_ITER_ALL,
            list: APC_LIST_ACTIVE,
            regex: None,
            keys: None,
            items: Vec::new(),
            index: 0,
            loaded: false,
            totals_ready: false,
            hits: 0,
            size: 0,
            count: 0,
        }
    }
}

pub fn construct(vm: &mut Vm, args: &mut crate::args::Arguments) -> Zval {
    let Some(this) = vm.this() else {
        return Zval::Null;
    };
    if !is_enabled(vm) {
        vm.throw_error("Error", "APC must be enabled to use APCUIterator");
        return Zval::Null;
    }

    let search = if crate::builtins::has_arg(args, 0) {
        Some(crate::builtins::arg(args, 0).deref())
    } else {
        None
    };
    let format = if crate::builtins::has_arg(args, 1) {
        crate::builtins::ext_kit::int_arg(args, 1, APC_ITER_ALL)
    } else {
        APC_ITER_ALL
    };
    let chunk_size = if crate::builtins::has_arg(args, 2) {
        crate::builtins::ext_kit::int_arg(args, 2, 0)
    } else {
        0
    };
    let list = if crate::builtins::has_arg(args, 3) {
        crate::builtins::ext_kit::int_arg(args, 3, APC_LIST_ACTIVE)
    } else {
        APC_LIST_ACTIVE
    };

    if format > APC_ITER_ALL {
        vm.error(1, "APCUIterator format is invalid");
        let _ = this.attach_native(IterState::new());
        return Zval::Null;
    }
    if chunk_size < 0 {
        vm.throw_error("Error", "APCUIterator chunk size must be 0 or greater");
        return Zval::Null;
    }
    if list != APC_LIST_ACTIVE && list != APC_LIST_DELETED {
        crate::builtins::ext_kit::warn(vm, "APCUIterator invalid list type");
        let _ = this.attach_native(IterState::new());
        return Zval::Null;
    }

    let mut regex = None;
    let mut keys = None;
    if let Some(search) = search {
        match search {
            Zval::Null => {}
            Zval::Str(pattern) if !pattern.as_bytes().is_empty() => {
                match pcre::get_compiled(vm, pattern.as_bytes()) {
                    Some(pce) => regex = Some(pce),
                    None => {
                        vm.error(
                            1,
                            format!(
                                "Could not compile regular expression: {}",
                                pattern.to_string_lossy()
                            ),
                        );
                        let _ = this.attach_native(IterState::new());
                        return Zval::Null;
                    }
                }
            }
            Zval::Arr(array) => {
                let mut set = HashSet::new();
                for (_, value) in array.iter() {
                    let value = value.deref();
                    if let Some(s) = vm.to_zstr(&value) {
                        set.insert(s.as_bytes().to_vec());
                    }
                }
                keys = Some(set);
            }
            Zval::Str(_) => {}
            other => {
                if let Some(s) = vm.to_zstr(&other)
                    && !s.as_bytes().is_empty()
                {
                    match pcre::get_compiled(vm, s.as_bytes()) {
                        Some(pce) => regex = Some(pce),
                        None => {
                            vm.error(
                                1,
                                format!(
                                    "Could not compile regular expression: {}",
                                    s.to_string_lossy()
                                ),
                            );
                            let _ = this.attach_native(IterState::new());
                            return Zval::Null;
                        }
                    }
                } else if vm.to_zstr(&other).is_none() {
                    return Zval::Null;
                }
            }
        }
    }

    let state = IterState {
        initialized: true,
        format,
        list,
        regex,
        keys,
        items: Vec::new(),
        index: 0,
        loaded: false,
        totals_ready: false,
        hits: 0,
        size: 0,
        count: 0,
    };
    let _ = this.attach_native(state);
    Zval::Null
}

fn matches_search(
    vm: &mut Vm,
    entry: &CacheEntry,
    regex: Option<&Rc<Pce>>,
    keys: Option<&HashSet<Vec<u8>>>,
) -> bool {
    if let Some(keys) = keys {
        return keys.contains(entry.key.as_ref());
    }
    if let Some(pce) = regex {
        let subject = ZStr::from_slice(&entry.key);
        return pcre::regex_is_match(vm, pce, &subject);
    }
    true
}

fn make_item(vm: &mut Vm, format: i64, entry: &CacheEntry) -> IterItem {
    let key = ZStr::from_slice(&entry.key);
    let mut current = ZArray::new();
    if format & APC_ITER_TYPE != 0 {
        current.set(Key::from_bytes(b"type"), Zval::from("user"));
    }
    if format & APC_ITER_KEY != 0 {
        current.set(Key::from_bytes(b"key"), Zval::Str(key.clone()));
    }
    if format & APC_ITER_VALUE != 0 {
        current.set(Key::from_bytes(b"value"), thaw(vm, &entry.value));
    }
    if format & APC_ITER_NUM_HITS != 0 {
        current.set(Key::from_bytes(b"num_hits"), Zval::Long(entry.nhits));
    }
    if format & APC_ITER_MTIME != 0 {
        current.set(Key::from_bytes(b"mtime"), Zval::Long(entry.mtime));
    }
    if format & APC_ITER_CTIME != 0 {
        current.set(Key::from_bytes(b"creation_time"), Zval::Long(entry.ctime));
    }
    if format & APC_ITER_DTIME != 0 {
        current.set(Key::from_bytes(b"deletion_time"), Zval::Long(entry.dtime));
    }
    if format & APC_ITER_ATIME != 0 {
        current.set(Key::from_bytes(b"access_time"), Zval::Long(entry.atime));
    }
    if format & APC_ITER_REFCOUNT != 0 {
        current.set(Key::from_bytes(b"ref_count"), Zval::Long(entry.ref_count));
    }
    if format & APC_ITER_MEM_SIZE != 0 {
        current.set(Key::from_bytes(b"mem_size"), Zval::Long(entry.mem_size));
    }
    if format & APC_ITER_TTL != 0 {
        current.set(Key::from_bytes(b"ttl"), Zval::Long(entry.ttl));
    }
    IterItem {
        key,
        current: Zval::arr(current),
    }
}

fn with_iter<R>(vm: &Vm, f: impl FnOnce(&mut IterState) -> R) -> Option<R> {
    vm.this()?.native(f)
}

fn ensure_initialized(vm: &mut Vm) -> bool {
    match with_iter(vm, |state| state.initialized) {
        Some(true) => true,
        _ => {
            vm.throw_error("Error", "Trying to use uninitialized APCUIterator");
            false
        }
    }
}

fn matching_entries(vm: &mut Vm) -> Vec<CacheEntry> {
    let (list, regex, keys) = with_iter(vm, |state| {
        (state.list, state.regex.clone(), state.keys.clone())
    })
    .unwrap_or((APC_LIST_ACTIVE, None, None));
    let now = cache_now(vm);
    let entries = match current_cache(vm) {
        Some(cache) if list == APC_LIST_DELETED => cache.snapshot_deleted(now),
        Some(cache) => cache.snapshot_active(now),
        None => Vec::new(),
    };
    entries
        .into_iter()
        .filter(|entry| matches_search(vm, entry, regex.as_ref(), keys.as_ref()))
        .collect()
}

fn load_items(vm: &mut Vm) {
    if with_iter(vm, |state| state.loaded).unwrap_or(true) {
        return;
    }
    let format = with_iter(vm, |state| state.format).unwrap_or(APC_ITER_ALL);
    let entries = matching_entries(vm);
    let mut items = Vec::with_capacity(entries.len());
    for entry in &entries {
        items.push(make_item(vm, format, entry));
        if vm.exception.is_some() {
            return;
        }
    }
    with_iter(vm, |state| {
        state.items = items;
        state.loaded = true;
        state.index = 0;
    });
}

fn ensure_totals(vm: &mut Vm) {
    if with_iter(vm, |state| state.totals_ready).unwrap_or(true) {
        return;
    }
    let entries = matching_entries(vm);
    let mut hits = 0i64;
    let mut size = 0i64;
    for entry in &entries {
        hits = hits.saturating_add(entry.nhits);
        size = size.saturating_add(entry.mem_size);
    }
    with_iter(vm, |state| {
        state.hits = hits;
        state.size = size;
        state.count = entries.len() as i64;
        state.totals_ready = true;
    });
}

pub fn rewind(vm: &mut Vm, _args: &mut crate::args::Arguments) -> Zval {
    if !ensure_initialized(vm) {
        return Zval::Null;
    }
    with_iter(vm, |state| {
        state.loaded = false;
        state.items.clear();
        state.index = 0;
    });
    load_items(vm);
    Zval::Null
}

pub fn next(vm: &mut Vm, _args: &mut crate::args::Arguments) -> Zval {
    if !ensure_initialized(vm) {
        return Zval::Null;
    }
    load_items(vm);
    with_iter(vm, |state| {
        if state.index < state.items.len() {
            state.index += 1;
        }
    });
    Zval::Null
}

pub fn valid(vm: &mut Vm, _args: &mut crate::args::Arguments) -> Zval {
    if !ensure_initialized(vm) {
        return Zval::Null;
    }
    load_items(vm);
    Zval::Bool(with_iter(vm, |state| state.index < state.items.len()).unwrap_or(false))
}

pub fn key(vm: &mut Vm, _args: &mut crate::args::Arguments) -> Zval {
    if !ensure_initialized(vm) {
        return Zval::Null;
    }
    load_items(vm);
    match with_iter(vm, |state| {
        state
            .items
            .get(state.index)
            .map(|item| Zval::Str(item.key.clone()))
    }) {
        Some(Some(key)) => key,
        _ => {
            vm.throw_error("Error", "Cannot call key() on invalid iterator");
            Zval::Null
        }
    }
}

pub fn current(vm: &mut Vm, _args: &mut crate::args::Arguments) -> Zval {
    if !ensure_initialized(vm) {
        return Zval::Null;
    }
    load_items(vm);
    match with_iter(vm, |state| {
        state
            .items
            .get(state.index)
            .map(|item| item.current.clone())
    }) {
        Some(Some(value)) => value,
        _ => {
            vm.throw_error("Error", "Cannot call current() on invalid iterator");
            Zval::Null
        }
    }
}

pub fn get_total_hits(vm: &mut Vm, _args: &mut crate::args::Arguments) -> Zval {
    totals(vm, |state| state.hits)
}

pub fn get_total_size(vm: &mut Vm, _args: &mut crate::args::Arguments) -> Zval {
    totals(vm, |state| state.size)
}

pub fn get_total_count(vm: &mut Vm, _args: &mut crate::args::Arguments) -> Zval {
    totals(vm, |state| state.count)
}

fn totals(vm: &mut Vm, read: impl FnOnce(&IterState) -> i64) -> Zval {
    if !ensure_initialized(vm) {
        return Zval::Null;
    }
    ensure_totals(vm);
    Zval::Long(with_iter(vm, |state| read(state)).unwrap_or(0))
}

pub fn delete_iterator(vm: &mut Vm, object: &crate::object::ZObj) -> bool {
    if !crate::vm::errors::is_instance_of_name(object.ce(), b"apcuiterator") {
        vm.error(
            1,
            "apc_delete object argument must be instance of APCUIterator.",
        );
        return false;
    }
    let keys = object.native(|state: &mut IterState| {
        if !state.initialized {
            None
        } else {
            Some((
                state.list,
                state.regex.clone(),
                state.keys.clone(),
                state.loaded,
                state
                    .items
                    .iter()
                    .map(|item| item.key.as_bytes().to_vec())
                    .collect::<Vec<_>>(),
            ))
        }
    });
    let Some(Some((list, regex, keys_filter, loaded, mut keys))) = keys else {
        vm.throw_error("Error", "Trying to use uninitialized APCUIterator");
        return false;
    };
    if !loaded {
        let now = cache_now(vm);
        let entries = match current_cache(vm) {
            Some(cache) if list == APC_LIST_DELETED => cache.snapshot_deleted(now),
            Some(cache) => cache.snapshot_active(now),
            None => Vec::new(),
        };
        keys = entries
            .into_iter()
            .filter(|entry| matches_search(vm, entry, regex.as_ref(), keys_filter.as_ref()))
            .map(|entry| entry.key.as_ref().to_vec())
            .collect();
    }
    let now = cache_now(vm);
    if let Some(cache) = current_cache(vm) {
        for key in keys {
            cache.delete(&key, now);
        }
    }
    true
}
