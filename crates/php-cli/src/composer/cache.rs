use std::env;
use std::fs::{self, File};
use std::io::{self, Read};
#[cfg(target_os = "macos")]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;
use sha1::{Digest, Sha1};

use super::{install::Package, tree_cache::TreeCache};

static CACHE_COLLECTED: AtomicBool = AtomicBool::new(false);

pub(super) struct Cache {
    root: PathBuf,
    read_only: bool,
    #[cfg(target_os = "macos")]
    ttl: std::time::Duration,
}

impl Cache {
    pub(super) fn from_config(project: &Path, manifest: &Value) -> Option<Self> {
        let ttl = cache_ttl(manifest, true);
        if ttl.is_zero() {
            return None;
        }
        let root = CachePaths::from_config(project, manifest).files?;
        if root.starts_with("/dev/null") {
            return None;
        }
        let read_only = read_only(manifest);
        Some(Self {
            root,
            read_only,
            #[cfg(target_os = "macos")]
            ttl,
        })
    }

    pub(super) fn maybe_gc(&self, manifest: &Value) {
        if self.read_only || !self.root.is_dir() {
            return;
        }
        if CACHE_COLLECTED.swap(true, Ordering::Relaxed) {
            return;
        }
        if env::var_os("COMPOSER_TEST_SUITE").is_some_and(|v| !v.is_empty() && v != "0") {
            return;
        }
        let mut buf = [0u8; 4];
        if getrandom::fill(&mut buf).is_err() {
            return;
        }
        // Matches Composer\Cache::gcIsNecessary(): 1-in-51 chance on normal runs.
        if u32::from_ne_bytes(buf) % 51 == 0 {
            let _ = super::clear_cache::gc_files_cache(&self.root, manifest);
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn tree_settings(&self) -> (PathBuf, bool, std::time::Duration) {
        (tree_path(&self.root), self.read_only, self.ttl)
    }

    fn path(&self, package: &Package, cache_key: &str) -> PathBuf {
        let key = hex::encode(Sha1::digest(cache_key.as_bytes()));
        self.root
            .join(&package.name)
            .join(format!("{key}.{}", package.dist_type()))
    }

    #[cfg(target_os = "macos")]
    pub(super) fn restore_tree(
        &self,
        package: &Package,
        url: &str,
        trees: &TreeCache,
        destination: &Path,
        work: &Path,
    ) -> bool {
        if package.dist_type() != "zip" || !trees.has_entries() {
            return false;
        }
        let Ok(file) = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.path(package, url))
        else {
            return false;
        };
        if !file.metadata().is_ok_and(|meta| meta.is_file()) {
            return false;
        }
        // The tree key identifies the bytes read here. If the archive is being
        // rewritten, a miss falls back to an independent ZIP snapshot.
        let Some(key) = trees.archive_key(&file, &package.checksum) else {
            return false;
        };
        if !trees.restore(&key, destination, work) {
            return false;
        }
        self.touch(&file);
        true
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn restore_tree(
        &self,
        _package: &Package,
        _url: &str,
        _trees: &TreeCache,
        _destination: &Path,
        _work: &Path,
    ) -> bool {
        false
    }

    fn touch(&self, file: &File) {
        if !self.read_only {
            let _ = file.set_times(fs::FileTimes::new().set_accessed(std::time::SystemTime::now()));
        }
    }

    pub(super) fn restore(&self, package: &Package, url: &str, archive: &Path) -> io::Result<bool> {
        let path = self.path(package, url);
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
        if !self.read_only
            && let Ok(file) = File::open(path)
        {
            self.touch(&file);
        }
        Ok(true)
    }

    /// Returns true when the staged archive was moved into the cache.
    pub(super) fn store(&self, package: &Package, url: &str, archive: &Path) -> bool {
        if self.read_only {
            return false;
        }
        let path = self.path(package, url);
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

#[cfg(target_os = "linux")]
pub(super) fn clone_snapshot(source: &Path, destination: &Path) -> bool {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;

    let Ok(input) = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(source)
    else {
        return false;
    };
    if !input.metadata().is_ok_and(|info| info.is_file()) {
        return false;
    }
    let Ok(output) = File::options()
        .write(true)
        .create_new(true)
        .open(destination)
    else {
        return false;
    };
    // Both descriptors stay open for the duration of the reflink request.
    if unsafe { libc::ioctl(output.as_raw_fd(), libc::FICLONE, input.as_raw_fd()) } == 0 {
        return true;
    }
    let _ = fs::remove_file(destination);
    false
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(super) fn clone_snapshot(_source: &Path, _destination: &Path) -> bool {
    false
}

pub(super) struct CachePaths {
    pub(super) base: Option<PathBuf>,
    pub(super) files: Option<PathBuf>,
    pub(super) repo: Option<PathBuf>,
    pub(super) vcs: Option<PathBuf>,
}

impl CachePaths {
    pub(super) fn from_config(project: &Path, manifest: &Value) -> Self {
        let home = env_path("HOME");
        let composer_home = env_path("COMPOSER_HOME")
            .map(|path| super::global::home().map_or(path, Path::to_owned));
        let default_cache = || {
            if let Some(home) = &composer_home {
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
        let expand_home = |path: PathBuf| -> Option<PathBuf> {
            if let Some(relative) = path.to_str().and_then(|path| path.strip_prefix("~/")) {
                Some(home.as_ref()?.join(relative))
            } else {
                Some(project.join(path))
            }
        };
        let base = configured(manifest, "COMPOSER_CACHE_DIR", "cache-dir")
            .or_else(default_cache)
            .and_then(expand_home);
        let child = |name: &str, env: &str, config: &str| -> Option<PathBuf> {
            let Some(path) = configured(manifest, env, config) else {
                return base.as_ref().map(|base| base.join(name));
            };
            let path = path.to_str()?;
            if path.contains("{$cache-dir}") {
                Some(PathBuf::from(
                    path.replace("{$cache-dir}", base.as_ref()?.to_str()?),
                ))
            } else {
                expand_home(PathBuf::from(path))
            }
        };
        let files = child("files", "COMPOSER_CACHE_FILES_DIR", "cache-files-dir");
        let repo = child("repo", "COMPOSER_CACHE_REPO_DIR", "cache-repo-dir");
        let vcs = child("vcs", "COMPOSER_CACHE_VCS_DIR", "cache-vcs-dir");
        Self {
            base,
            files,
            repo,
            vcs,
        }
    }
}

fn configured(manifest: &Value, env: &str, key: &str) -> Option<PathBuf> {
    env_path(env).or_else(|| {
        manifest["config"][key]
            .as_str()
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
    })
}

pub(super) fn cache_ttl(manifest: &Value, files: bool) -> std::time::Duration {
    let config = &manifest["config"];
    let mut ttl = config["cache-files-ttl"].as_i64().filter(|_| files);
    if ttl.is_none() {
        ttl = config["cache-ttl"].as_i64();
    }
    std::time::Duration::from_secs(ttl.unwrap_or(15_552_000).max(0) as u64)
}

pub(super) fn read_only(manifest: &Value) -> bool {
    env::var("COMPOSER_CACHE_READ_ONLY")
        .ok()
        .filter(|value| !value.is_empty())
        .map_or_else(
            || {
                manifest["config"]["cache-read-only"]
                    .as_bool()
                    .unwrap_or(false)
            },
            |value| !matches!(value.as_str(), "false" | "0"),
        )
}

pub(super) fn tree_path(root: &Path) -> PathBuf {
    let normalized: PathBuf = root.components().collect();
    let mut path = normalized.into_os_string();
    path.push(".php-rs-extracted-v3");
    path.into()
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
