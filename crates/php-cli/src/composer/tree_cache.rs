use std::path::{Path, PathBuf};

#[cfg(target_os = "macos")]
use std::{
    env, fs,
    io::{self, Read},
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, PermissionsExt},
    },
    time::{Duration, SystemTime},
};

#[cfg(target_os = "macos")]
use sha2::{Digest, Sha256};

#[cfg(target_os = "macos")]
use sha1::Sha1;

use super::cache::Cache;

pub(super) struct TreeCache {
    #[cfg(target_os = "macos")]
    root: PathBuf,
    #[cfg(target_os = "macos")]
    extractor: PathBuf,
    #[cfg(target_os = "macos")]
    fingerprint: Sha256,
    #[cfg(target_os = "macos")]
    has_entries: bool,
    #[cfg(target_os = "macos")]
    ttl: Duration,
    #[cfg(target_os = "macos")]
    read_only: bool,
}

impl TreeCache {
    #[cfg(target_os = "macos")]
    pub(super) fn new(cache: &Cache, work: &Path) -> Option<Self> {
        let (root, read_only, ttl) = cache.tree_settings();
        let cache_device = root
            .ancestors()
            .find_map(|parent| fs::metadata(parent).ok())?
            .dev();
        if cache_device != fs::metadata(work).ok()?.dev() {
            return None;
        }
        let mut fingerprint = Sha256::new();
        let extractor = env::split_paths(&env::var_os("PATH")?)
            .map(|directory| directory.join("unzip"))
            .find(|tool| {
                fs::metadata(tool).is_ok_and(|metadata| {
                    metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
                })
            })?;
        let mut tool_digest = Sha256::new();
        hash_file(&extractor, &mut tool_digest).ok()?;
        fingerprint.update(tool_digest.finalize());
        // Capture the directory creation mode without changing the process umask.
        let probe = tempfile::tempdir_in(work).ok()?;
        let path = probe.path().join("mode");
        fs::create_dir(&path).ok()?;
        if !super::cache::clone_snapshot(&path, &probe.path().join("clone")) {
            return None;
        }
        fingerprint.update(fs::metadata(path).ok()?.permissions().mode().to_ne_bytes());
        for name in ["LANG", "LC_ALL", "LC_CTYPE", "TZ"] {
            let value = env::var_os(name).unwrap_or_default();
            fingerprint.update(value.len().to_ne_bytes());
            fingerprint.update(value.as_os_str().as_bytes());
        }
        Some(Self {
            has_entries: root.is_dir(),
            root,
            extractor,
            fingerprint,
            ttl,
            read_only,
        })
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn new(_cache: &Cache, _work: &Path) -> Option<Self> {
        None
    }

    pub(super) fn unzip(&self) -> &Path {
        #[cfg(target_os = "macos")]
        return &self.extractor;
        #[cfg(not(target_os = "macos"))]
        Path::new("unzip")
    }

    #[cfg(target_os = "macos")]
    pub(super) fn key(&self, archive: &Path) -> Option<PathBuf> {
        self.archive_key(fs::File::open(archive).ok()?, "")
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn key(&self, _archive: &Path) -> Option<PathBuf> {
        None
    }

    #[cfg(target_os = "macos")]
    pub(super) fn has_entries(&self) -> bool {
        self.has_entries
    }

    #[cfg(target_os = "macos")]
    pub(super) fn archive_key(&self, archive: impl Read, checksum: &str) -> Option<PathBuf> {
        let mut digest = self.fingerprint.clone();
        let mut sha1 = (!checksum.is_empty()).then(Sha1::new);
        read_chunks(archive, |bytes| {
            digest.update(bytes);
            if let Some(sha1) = &mut sha1 {
                sha1.update(bytes);
            }
        })
        .ok()?;
        if sha1.is_some_and(|sha1| !hex::encode(sha1.finalize()).eq_ignore_ascii_case(checksum)) {
            return None;
        }
        Some(self.root.join(hex::encode(digest.finalize())))
    }

    #[cfg(target_os = "macos")]
    pub(super) fn restore(&self, key: &Path, destination: &Path, work: &Path) -> bool {
        let result = (|| -> io::Result<()> {
            let metadata = fs::symlink_metadata(key)?;
            if !metadata.is_dir() || age(&metadata) >= self.ttl {
                return Err(io::ErrorKind::NotFound.into());
            }
            let staging = tempfile::tempdir_in(work)?;
            let snapshot = staging.path().join("tree");
            super::cache::clone_snapshot(&key.join("tree"), &snapshot)
                .then_some(())
                .ok_or(io::ErrorKind::Unsupported)?;
            fs::create_dir_all(
                destination
                    .parent()
                    .expect("package has a vendor directory"),
            )?;
            fs::rename(snapshot, destination)
        })();
        result.is_ok()
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn restore(&self, _key: &Path, _destination: &Path, _work: &Path) -> bool {
        false
    }

    #[cfg(target_os = "macos")]
    pub(super) fn store(&self, key: &Path, source: &Path) {
        if self.read_only {
            return;
        }
        let result = (|| -> io::Result<()> {
            if let Ok(metadata) = fs::symlink_metadata(key) {
                if !metadata.is_dir() || age(&metadata) < self.ttl {
                    return Ok(());
                }
                let expired = tempfile::tempdir_in(&self.root)?;
                fs::rename(key, expired.path().join("expired"))?;
            }
            fs::create_dir_all(&self.root)?;
            let staging = tempfile::tempdir_in(&self.root)?;
            if super::cache::clone_snapshot(source, &staging.path().join("tree")) {
                fs::rename(staging.path(), key)?;
            }
            Ok(())
        })();
        let _ = result;
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn store(&self, _key: &Path, _source: &Path) {}
}

#[cfg(target_os = "macos")]
fn age(metadata: &fs::Metadata) -> Duration {
    metadata
        .modified()
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .unwrap_or_default()
}

#[cfg(target_os = "macos")]
fn hash_file(path: &Path, digest: &mut Sha256) -> io::Result<()> {
    read_chunks(fs::File::open(path)?, |bytes| digest.update(bytes))
}

#[cfg(target_os = "macos")]
fn read_chunks(mut input: impl Read, mut consume: impl FnMut(&[u8])) -> io::Result<()> {
    let mut buffer = [0; 64 * 1024];
    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 {
            return Ok(());
        }
        consume(&buffer[..count]);
    }
}
