//! Reusable snapshots of prepared disk files. Discovery and Composer scheduling
//! still use the current workspace, and workers validate the source before reuse.

use std::hash::BuildHasher;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use xxhash_rust::xxh3::{xxh3_64, xxh3_128, xxh3_128_with_seed};

use super::{FileIndex, Key, POSTING_HASHER, PostingKey, PreparedFile, PreparedPosting};
use crate::config::Config;

mod pack;
pub(in crate::analysis) mod shared_arc;
mod writer;
pub(crate) use writer::DiskWriter;

const MAX_ENTRY_BYTES: usize = 16 * 1024 * 1024;
const HEADER_BYTES: usize = 16 + 8;

pub(crate) struct DiskCache {
    directory: PathBuf,
    pack: OnceLock<Option<pack::Pack>>,
    hits: AtomicUsize,
    writer: Option<Arc<writer::WriteQueue>>,
}

pub(super) struct Entry {
    key: u128,
    revision: u128,
}

#[derive(Serialize)]
struct Snapshot<'a> {
    file: &'a FileIndex,
    postings: Vec<(&'a Key, &'a [u32])>,
}

#[derive(Deserialize)]
struct StoredSnapshot {
    file: FileIndex,
    postings: Vec<(Key, SmallVec<[u32; 1]>)>,
}

struct EntryBytes(Vec<u8>);

impl Write for EntryBytes {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > MAX_ENTRY_BYTES + HEADER_BYTES - self.0.len() {
            return Err(std::io::Error::other(
                "index snapshot exceeds its size limit",
            ));
        }
        self.0.write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl DiskCache {
    pub(crate) fn new(storage: &Path, writer: Option<&DiskWriter>) -> Self {
        Self {
            directory: storage.join("php-ls-index"),
            pack: OnceLock::new(),
            hits: AtomicUsize::new(0),
            writer: writer.map(DiskWriter::queue),
        }
    }

    pub(super) fn record_hit(&self) {
        self.hits.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn hits(&self) -> usize {
        self.hits.load(Ordering::Relaxed)
    }

    pub(super) fn save(&self, entry: Entry, prepared: &PreparedFile) {
        let Some(bytes) = entry.encode(prepared) else {
            return;
        };
        if let Some(writer) = &self.writer {
            writer.send(entry.key, bytes);
        } else if let Some(mut pack) = pack::PackWriter::open(&self.directory) {
            let _ = pack.append(&[(entry.key, &bytes)]);
        }
    }

    pub(super) fn entry(
        &self,
        source_path: &Path,
        vendor: bool,
        config: &Config,
        source: &[u8],
    ) -> Entry {
        let path_key = xxh3_128(source_path.as_os_str().as_encoded_bytes());
        let flags = u64::from(vendor)
            | (u64::from(config.short_open_tag) << 1)
            | (u64::from(config.diagnostics.undefined_variable) << 2);
        let seed = xxh3_64(env!("PHP_LS_INDEX_BUILD").as_bytes()) ^ flags;
        Entry {
            key: path_key,
            revision: xxh3_128_with_seed(source, seed),
        }
    }
    pub(super) fn load(&self, entry: &Entry, source_path: &Path) -> Option<PreparedFile> {
        let pack = self
            .pack
            .get_or_init(|| pack::Pack::open(&self.directory))
            .as_ref()?;
        entry.decode(pack.read(entry.key)?, source_path)
    }
}

impl Entry {
    fn decode(&self, record: Vec<u8>, source_path: &Path) -> Option<PreparedFile> {
        let (header, bytes) = record.split_at(HEADER_BYTES);
        let (revision, checksum) = header.split_at(16);
        if revision != self.revision.to_le_bytes() || checksum != xxh3_64(bytes).to_le_bytes() {
            return None;
        }

        let (snapshot, consumed): (StoredSnapshot, _) = shared_arc::in_snapshot(|| {
            bincode::serde::borrow_decode_from_slice(
                bytes,
                bincode::config::standard().with_limit::<MAX_ENTRY_BYTES>(),
            )
        })
        .ok()?;
        if consumed != bytes.len() || snapshot.file.path != source_path {
            return None;
        }
        drop(record);
        let mut prepared = PreparedFile {
            file: snapshot.file,
            entries: super::FilePostings::with_capacity(snapshot.postings.len()),
            posting_count: 0,
        };
        prepared.file.index_cursor();
        for (key, indices) in snapshot.postings {
            prepared.posting_count += indices.len();
            let posting = PreparedPosting {
                key: Arc::new(PostingKey {
                    hash: POSTING_HASHER.hash_one(&key),
                    value: key,
                }),
                indices,
            };
            prepared
                .entries
                .insert_unique(posting.key.hash, posting, |entry| entry.key.hash);
        }
        Some(prepared)
    }

    fn encode(&self, prepared: &PreparedFile) -> Option<Vec<u8>> {
        let snapshot = Snapshot {
            file: &prepared.file,
            postings: prepared
                .entries
                .iter()
                .map(|entry| (&entry.key.value, entry.indices.as_slice()))
                .collect(),
        };
        let mut bytes = EntryBytes(vec![0; HEADER_BYTES]);
        shared_arc::in_snapshot(|| {
            bincode::serde::encode_into_std_write(
                &snapshot,
                &mut bytes,
                bincode::config::standard(),
            )
        })
        .ok()?;
        let mut bytes = bytes.0;
        let checksum = xxh3_64(&bytes[HEADER_BYTES..]);
        bytes[..16].copy_from_slice(&self.revision.to_le_bytes());
        bytes[16..HEADER_BYTES].copy_from_slice(&checksum.to_le_bytes());
        Some(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::index::WorkspaceIndex;
    use std::fs::{self, File};

    #[test]
    fn reuses_postings_and_ranges_and_rechecks_source_and_options() {
        let workspace = tempfile::tempdir().unwrap();
        let storage = tempfile::tempdir().unwrap();
        let path = workspace.path().join("fixture.php");
        let source = b"<?php class Original {} function example() { return new Original(); }";
        fs::write(&path, source).unwrap();
        let open = || DiskCache::new(storage.path(), None);
        let cache = open();
        let mut config = Config::default();

        let initial =
            PreparedFile::read_cached(path.clone(), false, &config, Some(&cache)).unwrap();
        let entry = cache.entry(&path, false, &config, source);
        let restored = open().load(&entry, &path).expect("reusable snapshot");
        assert_eq!(restored.posting_count(), initial.posting_count());
        assert_eq!(restored.file.decl_range(0), initial.file.decl_range(0));
        assert_eq!(
            restored.file.reference_ranges.get(0),
            initial.file.reference_ranges.get(0)
        );
        assert_eq!(
            restored.file.calls_in(1).count(),
            initial.file.calls_in(1).count()
        );
        let mut index = WorkspaceIndex::default();
        index.insert_prepared(restored);
        assert_eq!(index.class_decls("original").len(), 1);

        config.diagnostics.undefined_variable = true;
        assert!(
            open()
                .load(&cache.entry(&path, false, &config, source), &path)
                .is_none()
        );
        config.diagnostics.undefined_variable = false;

        let changed = b"<?php class Replaced {} function example() { return new Replaced(); }";
        assert_eq!(source.len(), changed.len());
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        fs::write(&path, changed).unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(modified))
            .unwrap();
        assert!(
            open()
                .load(&cache.entry(&path, false, &config, changed), &path)
                .is_none()
        );
        let replacement =
            PreparedFile::read_cached(path.clone(), false, &config, Some(&cache)).unwrap();
        index.insert_prepared(replacement);
        assert!(index.class_decls("original").is_empty());
        assert_eq!(index.class_decls("replaced").len(), 1);

        let entry = cache.entry(&path, false, &config, changed);
        let pack_path = cache.directory.join("snapshots.pack");
        let mut contents = fs::read(&pack_path).unwrap();
        *contents.last_mut().unwrap() ^= 1;
        fs::write(&pack_path, contents).unwrap();
        let damaged_cache = open();
        assert!(damaged_cache.load(&entry, &path).is_none());
        assert!(
            PreparedFile::read_cached(path.clone(), false, &config, Some(&damaged_cache)).is_some()
        );
        assert!(open().load(&entry, &path).is_some());

        fs::remove_file(&path).unwrap();
        assert!(PreparedFile::read_cached(path, false, &config, Some(&cache)).is_none());
    }
}
