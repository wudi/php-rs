use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, Write};
use std::os::unix::ffi::OsStringExt;
use std::path::Path;

use tempfile::Builder;

use super::Result;

pub(super) fn serve() -> Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    loop {
        let mut args = Vec::with_capacity(4);
        for _ in 0..4 {
            let mut field = Vec::new();
            if input.read_until(0, &mut field)? == 0 || field.pop() != Some(0) {
                return Ok(());
            }
            args.push(OsString::from_vec(field));
        }
        output.write_all(if extract(args).is_ok() { b"1" } else { b"0" })?;
        output.flush()?;
    }
}

fn extract(args: Vec<OsString>) -> Result<()> {
    let [mode, destination, cache_dir, key] = args.as_slice() else {
        return Err("invalid ZIP helper arguments".into());
    };
    let destination = Path::new(destination);
    let root = Path::new(cache_dir).join(".php-rs-extracted-v2");
    let key = key.to_str().ok_or("invalid ZIP cache key")?;
    let valid_key = key.split_once('-').is_some_and(|(mask, digest)| {
        mask.len() == 3
            && mask.bytes().all(|b| matches!(b, b'0'..=b'7'))
            && digest.len() == 64
            && digest.bytes().all(|b| b.is_ascii_hexdigit())
    });
    if !valid_key {
        return Err("invalid ZIP cache key".into());
    }
    let cached = root.join(key);
    match mode.to_str() {
        Some("restore") => {
            let parent = destination
                .parent()
                .ok_or("missing ZIP destination parent")?;
            restore(&cached, destination, parent)
        }
        Some("store") => store(destination, &cached, &root),
        _ => Err("invalid ZIP helper mode".into()),
    }
}

fn restore(source: &Path, destination: &Path, parent: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    // Composer creates an empty extraction directory before invoking us.
    // clonefile publishes the clone atomically. Recreate the empty directory
    // if cloning fails so Composer can fall back to its usual extractor.
    if fs::remove_dir(destination).is_ok() {
        let result = clone_tree(source, destination);
        if result.is_err() {
            fs::create_dir(destination)?;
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
