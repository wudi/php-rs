//! Shares short names between files built by the same workspace scan.

use std::cell::RefCell;
use std::sync::{Arc, Mutex};

use hashbrown::HashSet;
use xxhash_rust::xxh3::xxh3_64;

const SHARDS: usize = 32;
const NAMES_PER_SHARD: usize = 512;
const MAX_NAME_BYTES: usize = 96;

#[derive(Default)]
pub(crate) struct ScanStrings([Mutex<HashSet<Arc<str>>>; SHARDS]);

thread_local! {
    static ACTIVE: RefCell<Option<Arc<ScanStrings>>> = const { RefCell::new(None) };
}

pub(crate) struct ActiveScanStrings;

impl ScanStrings {
    pub(crate) fn install(self: &Arc<Self>) -> ActiveScanStrings {
        ACTIVE.set(Some(self.clone()));
        ActiveScanStrings
    }

    fn intern(&self, text: &str) -> Arc<str> {
        let shard = xxh3_64(text.as_bytes()) as usize % SHARDS;
        let mut names = self.0[shard].lock().expect("scan strings");
        if let Some(existing) = names.get(text) {
            return existing.clone();
        }
        if names.len() == NAMES_PER_SHARD {
            names.clear();
        }
        let name: Arc<str> = text.into();
        names.insert(name.clone());
        name
    }
}

impl Drop for ActiveScanStrings {
    fn drop(&mut self) {
        ACTIVE.set(None);
    }
}

pub(super) fn intern(text: &str) -> Arc<str> {
    if text.len() > MAX_NAME_BYTES {
        return text.into();
    }
    ACTIVE.with_borrow(|active| {
        active
            .as_ref()
            .map_or_else(|| text.into(), |strings| strings.intern(text))
    })
}
