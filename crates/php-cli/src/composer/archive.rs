use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};

use sha2::{Digest, Sha256};
use tempfile::Builder;

use super::Result;

pub(super) fn extract(args: Vec<OsString>) -> Result<()> {
    let [file, destination, cache_dir, mode, umask] = args.as_slice() else {
        return Err("invalid ZIP helper arguments".into());
    };
    let file = Path::new(file);
    let destination = Path::new(destination);
    let parent = destination
        .parent()
        .ok_or("missing ZIP destination parent")?;
    let root = Path::new(cache_dir).join(".php-rs-extracted-v1");
    let mut digest = Sha256::new();
    let mut input = BufReader::new(File::open(file)?);
    loop {
        let data = input.fill_buf()?;
        if data.is_empty() {
            break;
        }
        digest.update(data);
        let len = data.len();
        input.consume(len);
    }
    let umask = umask
        .to_str()
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|mask| *mask <= 0o777)
        .ok_or("invalid ZIP helper umask")?;
    let cached = root.join(format!("{:03o}-{}", umask, hex::encode(digest.finalize())));

    if cached.is_dir() && restore(&cached, destination, parent).is_ok() {
        return Ok(());
    }

    let work = Builder::new().prefix("php-rs-zip-").tempdir_in(parent)?;
    let tree = work.path().join("tree");
    fs::create_dir(&tree)?;
    let status = Command::new("unzip")
        .args(["-qq"])
        .arg(file)
        .arg("-d")
        .arg(&tree)
        .stdin(Stdio::null())
        .output()?;
    if !status.status.success() {
        return Err("unzip could not extract the archive".into());
    }

    if mode == "write" {
        // Some destinations are on a separate filesystem. Cache writes are
        // optional, and only complete trees are published.
        let _ = store(&tree, &cached, &root);
    }
    fs::rename(tree, destination)?;
    Ok(())
}

fn restore(source: &Path, destination: &Path, parent: &Path) -> Result<()> {
    let work = Builder::new().prefix("php-rs-zip-").tempdir_in(parent)?;
    let tree = work.path().join("tree");
    clone_tree(source, &tree)?;
    fs::rename(tree, destination)?;
    Ok(())
}

fn store(tree: &Path, cached: &Path, root: &Path) -> Result<()> {
    fs::create_dir_all(root)?;
    let work = Builder::new().prefix("php-rs-zip-").tempdir_in(root)?;
    let staged = work.path().join("tree");
    clone_tree(tree, &staged)?;
    fs::rename(staged, cached)?;
    Ok(())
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
