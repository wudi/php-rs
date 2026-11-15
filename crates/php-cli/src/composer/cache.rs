use std::env;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde_json::Value;
use sha1::{Digest, Sha1};

use super::install::Package;

pub(super) struct Cache {
    root: PathBuf,
    read_only: bool,
    #[cfg(target_os = "macos")]
    ttl: std::time::Duration,
}

impl Cache {
    pub(super) fn from_config(project: &Path, manifest: &Value) -> Option<Self> {
        let ttl = manifest
            .pointer("/config/cache-files-ttl")
            .or_else(|| manifest.pointer("/config/cache-ttl"));
        if ttl
            .and_then(Value::as_i64)
            .is_some_and(|seconds| seconds <= 0)
        {
            return None;
        }
        let home = env_path("HOME");
        let composer_home = env_path("COMPOSER_HOME");
        let default_cache = || {
            if let Some(home) = composer_home {
                return Some(home.join("cache"));
            }
            if cfg!(target_os = "macos") {
                return Some(home.as_ref()?.join("Library/Caches/composer"));
            }
            Some(
                env_path("XDG_CACHE_HOME")
                    .or_else(|| home.as_ref().map(|home| home.join(".cache")))?
                    .join("composer"),
            )
        };
        let base = env_path("COMPOSER_CACHE_DIR")
            .or_else(|| {
                manifest
                    .pointer("/config/cache-dir")
                    .and_then(Value::as_str)
                    .map(PathBuf::from)
            })
            .or_else(default_cache);
        let directory = env_path("COMPOSER_CACHE_FILES_DIR")
            .or_else(|| {
                manifest
                    .pointer("/config/cache-files-dir")
                    .and_then(Value::as_str)
                    .map(PathBuf::from)
            })
            .or_else(|| base.as_ref().map(|base| base.join("files")))?;
        let directory = directory.to_str()?;
        if directory.is_empty() {
            return None;
        }
        let directory = if directory.contains("{$cache-dir}") {
            directory.replace("{$cache-dir}", base.as_ref()?.to_str()?)
        } else {
            directory.to_owned()
        };
        let root = if let Some(relative) = directory.strip_prefix("~/") {
            home?.join(relative)
        } else {
            project.join(directory)
        };
        if root.starts_with("/dev/null") {
            return None;
        }
        let read_only = env::var("COMPOSER_CACHE_READ_ONLY")
            .ok()
            .filter(|value| !value.is_empty())
            .map_or_else(
                || {
                    manifest
                        .pointer("/config/cache-read-only")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                },
                |value| !matches!(value.as_str(), "false" | "0"),
            );
        Some(Self {
            root,
            read_only,
            #[cfg(target_os = "macos")]
            ttl: std::time::Duration::from_secs(ttl.and_then(Value::as_u64).unwrap_or(15_552_000)),
        })
    }

    #[cfg(target_os = "macos")]
    pub(super) fn tree_settings(&self) -> (PathBuf, bool, std::time::Duration) {
        let mut path = self.root.as_os_str().to_owned();
        path.push(".php-rs-extracted-v3");
        (path.into(), self.read_only, self.ttl)
    }

    fn path(&self, package: &Package) -> PathBuf {
        let key = hex::encode(Sha1::digest(package.url.as_bytes()));
        self.root.join(&package.name).join(format!("{key}.zip"))
    }

    pub(super) fn restore(&self, package: &Package, archive: &Path) -> io::Result<bool> {
        let path = self.path(package);
        if !fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_file()) {
            return Ok(false);
        }
        // Composer can rewrite a cache entry in place. Use an independent
        // snapshot so checksum validation and extraction see the same bytes.
        if !clone_snapshot(&path, archive) && fs::copy(&path, archive).is_err() {
            return Ok(false);
        }
        if !package.checksum.is_empty()
            && !checksum_matches(archive, &package.checksum).unwrap_or(false)
        {
            fs::remove_file(archive)?;
            return Ok(false);
        }
        Ok(true)
    }

    /// Returns true when the staged archive was moved into the cache.
    pub(super) fn store(&self, package: &Package, archive: &Path) -> bool {
        if self.read_only {
            return false;
        }
        let path = self.path(package);
        let result = (|| -> io::Result<bool> {
            let parent = path.parent().expect("cache archive has a parent");
            fs::create_dir_all(parent)?;
            match fs::rename(archive, &path) {
                Ok(()) => return Ok(true),
                Err(error) if error.raw_os_error() == Some(libc::EXDEV) => {}
                Err(error) => return Err(error),
            }
            let mut temp = tempfile::NamedTempFile::new_in(parent)?;
            io::copy(&mut File::open(archive)?, temp.as_file_mut())?;
            temp.persist(path)?;
            Ok(false)
        })();
        // A cache write failure does not affect the installation.
        result.unwrap_or(false)
    }
}

#[cfg(target_os = "macos")]
pub(super) fn clone_snapshot(source: &Path, destination: &Path) -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let (Ok(source), Ok(destination)) = (
        CString::new(source.as_os_str().as_bytes()),
        CString::new(destination.as_os_str().as_bytes()),
    ) else {
        return false;
    };
    const CLONE_NOFOLLOW: u32 = 1;
    // Both paths are valid C strings for the duration of the call.
    unsafe { libc::clonefile(source.as_ptr(), destination.as_ptr(), CLONE_NOFOLLOW) == 0 }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn clone_snapshot(_source: &Path, _destination: &Path) -> bool {
    false
}

fn env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn checksum_matches(path: &Path, expected: &str) -> io::Result<bool> {
    let mut file = File::open(path)?;
    let mut digest = Sha1::new();
    let mut bytes = [0; 64 * 1024];
    loop {
        let count = file.read(&mut bytes)?;
        if count == 0 {
            return Ok(hex::encode(digest.finalize()).eq_ignore_ascii_case(expected));
        }
        digest.update(&bytes[..count]);
    }
}
