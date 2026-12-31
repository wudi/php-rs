//! Process-wide cache of immutable parsed databases.

use std::fs::Metadata;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::SystemTime;

use super::db::Database;

const MAX_ENTRIES: usize = 8;
const MAX_BYTES: usize = 256 << 20;

/// Identity of one version of a file.
#[derive(PartialEq, Eq)]
pub(super) struct FileId {
    path: Vec<u8>,
    len: u64,
    modified: SystemTime,
    #[cfg(unix)]
    inode: (u64, u64, i64, i64),
}

impl FileId {
    /// `None` when the platform cannot tell versions apart.
    pub(super) fn new(path: Vec<u8>, meta: &Metadata) -> Option<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Some(Self {
            path,
            len: meta.len(),
            modified: meta.modified().ok()?,
            #[cfg(unix)]
            inode: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
        })
    }
}

/// Recently used databases, newest last.
#[derive(Default)]
pub(super) struct DbCache {
    entries: Mutex<Vec<(FileId, Arc<Database>)>>,
}

impl DbCache {
    fn lock(&self) -> MutexGuard<'_, Vec<(FileId, Arc<Database>)>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn get(&self, id: &FileId) -> Option<Arc<Database>> {
        let mut entries = self.lock();
        let index = entries.iter().position(|(key, _)| key == id)?;
        entries[index..].rotate_left(1);
        entries.last().map(|(_, db)| Arc::clone(db))
    }

    pub(super) fn insert(&self, id: FileId, db: Arc<Database>) {
        if db.len() > MAX_BYTES {
            return;
        }
        let mut entries = self.lock();
        entries.retain(|(key, _)| key.path != id.path);
        let mut total: usize = db.len() + entries.iter().map(|(_, d)| d.len()).sum::<usize>();
        while entries.len() >= MAX_ENTRIES || total > MAX_BYTES {
            total -= entries.remove(0).1.len();
        }
        entries.push((id, db));
    }
}
