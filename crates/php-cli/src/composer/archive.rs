use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, BufRead, Read, Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::thread;
use std::time::{Duration, SystemTime};

use sha2::Digest;
use tempfile::{Builder, TempDir};

use super::Result;

// Keep the prune lock until the staging directory has been removed.
type PruneWork = (TempDir, fs::File);

pub(super) fn serve() -> Result<()> {
    thread::scope(|scope| {
        let mut input = io::stdin().lock();
        let mut output = io::stdout().lock();
        let mut fields: [Vec<u8>; 4] = Default::default();
        let mut pruning: Option<thread::ScopedJoinHandle<()>> = None;
        let mut pending_digests = HashMap::new();
        loop {
            for field in &mut fields {
                field.clear();
                if input.read_until(0, field)? == 0 || field.pop() != Some(0) {
                    return Ok(());
                }
            }
            let args = fields.each_ref().map(|field| OsStr::from_bytes(field));
            if args[0] == "hash-start" {
                // Allow initial ZIP extraction to run while we read the archive.
                // Bound the number of jobs even if an extraction fails and
                // Composer never asks for its digest.
                let mut started = false;
                if pending_digests.len() < 4 && !pending_digests.contains_key(args[3]) {
                    let path = Path::new(args[1]).to_path_buf();
                    if let Ok(job) =
                        thread::Builder::new().spawn_scoped(scope, move || archive_digest(&path))
                    {
                        pending_digests.insert(args[3].to_os_string(), job);
                        started = true;
                    }
                }
                output.write_all(if started { b"1" } else { b"0" })?;
                output.flush()?;
                continue;
            }
            if args[0] == "hash" {
                let digest = match pending_digests.remove(args[3]) {
                    Some(job) => job
                        .join()
                        .unwrap_or_else(|_| Err(io::ErrorKind::Other.into())),
                    None => archive_digest(Path::new(args[1])),
                };
                match digest {
                    Ok(digest) => {
                        output.write_all(b"1")?;
                        output.write_all(&digest)?;
                    }
                    Err(_) => output.write_all(b"0")?,
                }
                output.flush()?;
                continue;
            }
            if args[0] == "hash-discard" {
                if let Some(job) = pending_digests.remove(args[3]) {
                    let _ = job.join();
                }
                // A rejected extraction does not need to wait for a reply.
                continue;
            }
            if args[0] == "prune-async" {
                if let Some(previous) = pruning.take() {
                    let _ = previous.join();
                }
                if let Some(ttl) = args[3].to_str().and_then(|seconds| seconds.parse().ok()) {
                    let root = cache_root(args[2]);
                    // Restores check each entry's age independently. Let
                    // them proceed while this scan stages and removes old entries.
                    pruning = thread::Builder::new()
                        .spawn_scoped(scope, move || {
                            let _ = prune(&root, Duration::from_secs(ttl), false);
                        })
                        .ok();
                }
                continue;
            }
            let ok = extract(args).is_ok();
            output.write_all(if ok { b"1" } else { b"0" })?;
            output.flush()?;
        }
    })
}

fn archive_digest(path: &Path) -> io::Result<[u8; 64]> {
    let file = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut output = [0; 64];
    hex::encode_to_slice(super::sha256_reader(file)?.finalize(), &mut output)
        .expect("SHA-256 hex encoding uses exactly 64 bytes");
    Ok(output)
}

fn extract([mode, destination, cache_dir, key]: [&OsStr; 4]) -> Result<Option<PruneWork>> {
    let destination = Path::new(destination);
    let root = cache_root(cache_dir);
    let key = key.to_str().ok_or("invalid ZIP cache key")?;
    if mode == "prune" {
        return prune(&root, Duration::from_secs(key.parse()?), false);
    }
    // Writable restores carry a TTL. Read-only caches retain Composer's
    // existing behavior of reusing entries regardless of age.
    let (key, ttl) = if mode == "restore" {
        match key.split_once(':') {
            Some((key, ttl)) => (key, Some(ttl.parse::<i64>()?)),
            None => (key, None),
        }
    } else {
        (key, None)
    };
    if !valid_key(key) {
        return Err("invalid ZIP cache key".into());
    }
    let cached = root.join(key);
    match mode.to_str() {
        Some("restore") => {
            let parent = destination
                .parent()
                .ok_or("missing ZIP destination parent")?;
            restore(&cached, destination, parent, ttl).map(|()| None)
        }
        Some("store") => store(destination, &cached, &root).map(|()| None),
        _ => Err("invalid ZIP helper mode".into()),
    }
}

fn cache_root(cache_dir: &OsStr) -> std::path::PathBuf {
    let mut root = cache_dir.to_os_string();
    root.push(".php-rs-extracted-v2");
    root.into()
}

fn valid_key(key: &str) -> bool {
    key.split_once('-').is_some_and(|(mask, digest)| {
        mask.len() == 3
            && mask.bytes().all(|b| matches!(b, b'0'..=b'7'))
            && digest.len() == 64
            && digest.bytes().all(|b| b.is_ascii_hexdigit())
    })
}

pub(super) fn prune_cache(mut args: impl Iterator<Item = OsString>) -> Result<()> {
    let directory = args.next().ok_or("missing Composer cache directory")?;
    let ttl = args.next().ok_or("missing Composer cache TTL")?;
    let ttl = ttl.to_str().ok_or("invalid Composer cache TTL")?.parse()?;
    prune(&cache_root(&directory), Duration::from_secs(ttl), true).map(drop)
}

fn prune(root: &Path, ttl: Duration, wait: bool) -> Result<Option<PruneWork>> {
    match fs::symlink_metadata(root) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let mut lock = match fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(".prune.lock"))
    {
        Ok(lock) => lock,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if wait {
        lock.lock()?;
    } else {
        match lock.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => return Ok(None),
            Err(fs::TryLockError::Error(error)) => return Err(error.into()),
        }
    }

    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_secs() as i64;
    let ttl_seconds = i64::try_from(ttl.as_secs()).unwrap_or(i64::MAX);
    if !wait && prune_is_current(&mut lock, now, ttl_seconds) {
        return Ok(None);
    }
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut work = None;
    // Entries added after this scan have a ctime no earlier than now.
    let mut next_expiry = now.saturating_add(ttl_seconds);
    for entry in entries {
        let Ok(entry) = entry else {
            next_expiry = now;
            continue;
        };
        if !entry.file_name().to_str().is_some_and(valid_key) {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            next_expiry = now;
            continue;
        };
        if !metadata.is_dir() {
            continue;
        }
        // Use the new inode change time without rewriting directory metadata.
        let expiry = metadata.ctime().saturating_add(ttl_seconds);
        if expiry <= now {
            // Move the entry out of the lookup path before recursive removal.
            if work.is_none() {
                work = Some(Builder::new().prefix("php-rs-prune-").tempdir_in(root)?);
            }
            let staging = work.as_ref().expect("prune staging directory exists");
            if fs::rename(entry.path(), staging.path().join(entry.file_name())).is_err() {
                next_expiry = now;
            }
        } else {
            next_expiry = next_expiry.min(expiry);
        }
    }
    // Keep the deadline in the lock file so installers agree on the next
    // expiry. Explicit clear-cache always scans and replaces the deadline.
    let _ = (|| -> io::Result<()> {
        lock.rewind()?;
        lock.set_len(0)?;
        write!(lock, "{ttl_seconds} {now} {next_expiry}")
    })();
    Ok(work.map(|staging| (staging, lock)))
}

fn prune_is_current(lock: &mut fs::File, now: i64, ttl: i64) -> bool {
    let mut state = String::new();
    if lock.take(80).read_to_string(&mut state).is_err() {
        return false;
    }
    let times: Vec<_> = state
        .split_ascii_whitespace()
        .map(str::parse::<i64>)
        .collect();
    matches!(times.as_slice(), [Ok(previous_ttl), Ok(scanned), Ok(expiry)]
        if *previous_ttl == ttl && *scanned <= now && now < *expiry
            && now.saturating_sub(*scanned) < 60)
}

fn restore(source: &Path, destination: &Path, parent: &Path, ttl: Option<i64>) -> Result<()> {
    let metadata = fs::symlink_metadata(source)?;
    if !metadata.is_dir() {
        return Err("cached ZIP extraction is not a directory".into());
    }
    if let Some(ttl) = ttl {
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)?
            .as_secs() as i64;
        if metadata.ctime().saturating_add(ttl) <= now {
            return Err("cached ZIP extraction has expired".into());
        }
    }

    #[cfg(target_os = "macos")]
    if let Ok(metadata) = fs::symlink_metadata(destination)
        && metadata.is_dir()
        && fs::remove_dir(destination).is_ok()
    {
        // The worker can have an older umask than Composer when a script
        // calls umask() after the worker starts.
        let result = clone_tree(source, destination);
        if result.is_err() {
            fs::create_dir(destination)?;
            fs::set_permissions(destination, metadata.permissions())?;
        }
        return result.map_err(Into::into);
    }

    let work = Builder::new().prefix("php-rs-zip-").tempdir_in(parent)?;
    let tree = work.path().join("tree");
    clone_tree(source, &tree)?;
    fs::rename(tree, destination)?;
    Ok(())
}

fn store(tree: &Path, cached: &Path, root: &Path) -> Result<()> {
    // Try the clone first so subsequent stores can reuse the existing root
    // without attempting to create it again.
    let result = match clone_tree(tree, cached) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // Another writer may have created the root since clone_tree ran.
            fs::create_dir_all(root)?;
            clone_tree(tree, cached)
        }
        result => result,
    };
    // A concurrent installer can publish the same entry first.
    match result {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists && cached.is_dir() => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(target_os = "macos")]
fn clone_tree(source: &Path, destination: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let source = CString::new(source.as_os_str().as_bytes())?;
    let destination = CString::new(destination.as_os_str().as_bytes())?;
    // Both C strings live through the call. clonefile copies a directory tree
    // without linking installed mutable files back to the cache.
    // CLONE_NOFOLLOW from sys/clonefile.h is missing from libc.
    const CLONE_NOFOLLOW: u32 = 0x0001;
    if unsafe { libc::clonefile(source.as_ptr(), destination.as_ptr(), CLONE_NOFOLLOW) } == 0 {
        return Ok(());
    }
    Err(io::Error::last_os_error())
}

#[cfg(not(target_os = "macos"))]
fn clone_tree(_source: &Path, _destination: &Path) -> io::Result<()> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}
