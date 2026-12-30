//! Extract into the installer's private staging directory. The caller moves
//! the completed package into place only after every entry has been checked.

use std::fs::{self, File, FileTimes};
use std::io::{self, BufReader};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zip::{DateTime, ExtraField, System, ZipArchive};

/// ZIP's two-second DOS timestamp is local wall time. An extended timestamp,
/// when present, is already Unix time and takes precedence.
fn local_time(date: DateTime) -> Option<SystemTime> {
    // SAFETY: a zeroed tm has valid integer and null pointer fields. mktime
    // reads the filled local date and obtains DST from the active time zone.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = i32::from(date.year()) - 1900;
    tm.tm_mon = i32::from(date.month()) - 1;
    tm.tm_mday = i32::from(date.day());
    tm.tm_hour = i32::from(date.hour());
    tm.tm_min = i32::from(date.minute());
    tm.tm_sec = i32::from(date.second());
    tm.tm_isdst = -1;
    let seconds = unsafe { libc::mktime(&mut tm) };
    UNIX_EPOCH.checked_add(Duration::from_secs(seconds.try_into().ok()?))
}

struct Metadata {
    path: PathBuf,
    modified: Option<SystemTime>,
    mode: Option<u32>,
}

// Info-ZIP skips an internal ".." component without removing the preceding
// directory. Normalize only these unusual archives, copying compressed bytes
// unchanged so the same extractor still validates links, sizes and CRCs.
fn normalize_parents(
    mut archive: ZipArchive<BufReader<File>>,
    payload: &Path,
) -> io::Result<ZipArchive<BufReader<File>>> {
    let has_parent = |name: &str| name.split(['/', '\\']).any(|part| part == "..");
    if !archive
        .file_names()
        .any(|name| name.is_ok_and(|n| has_parent(&n)))
    {
        return Ok(archive);
    }
    let mut output = zip::ZipWriter::new(tempfile::tempfile_in(payload)?);
    for index in 0..archive.len() {
        let entry = archive.by_index_raw(index)?;
        if !has_parent(&entry.name()?) {
            output.raw_copy_file(entry)?;
            continue;
        }
        // Reject names which would climb above the archive root even before
        // applying the compatibility rule.
        if entry.enclosed_name().is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid ZIP entry path",
            ));
        }
        let mut name = entry.mangled_name()?.to_string_lossy().into_owned();
        if entry.is_dir() {
            name.push('/');
        }
        output.raw_copy_file_rename(entry, name)?;
    }
    Ok(ZipArchive::new(BufReader::new(output.finish()?))?)
}

pub(super) fn extract(path: &Path, payload: &Path) -> io::Result<()> {
    let mut archive = ZipArchive::new(BufReader::new(File::open(path)?))?;
    if archive.is_empty() || archive.has_duplicate_names() || archive.has_overlapping_entries()? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Empty, duplicate or overlapping ZIP entries",
        ));
    }
    let mut archive = normalize_parents(archive, payload)?;
    // Include every entry, even dotfiles, when detecting a single wrapper.
    // Unwrap during extraction so zip checks relative symlinks against the
    // final package boundary and can still preserve dangling internal links.
    let wrapper = archive.root_dir(|_| true)?.unwrap_or_default();
    let default_mode = payload.metadata()?.permissions().mode() & 0o777;
    let mut metadata = Vec::new();
    #[cfg(target_os = "macos")]
    let mut links = Vec::new();
    for index in 0..archive.len() {
        let entry = archive.by_index_raw(index)?;
        let relative = entry
            .enclosed_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid ZIP entry path"))?;
        let name = relative.strip_prefix(&wrapper).map_err(io::Error::other)?;
        let target = payload.join(name);
        // Create implicit directories with the process umask before the
        // extractor creates any links. Explicit modes are restored by zip.
        if entry.is_dir() {
            fs::create_dir_all(&target)?;
        } else {
            let parent = name
                .parent()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Empty ZIP file name"))?;
            fs::create_dir_all(payload.join(parent))?;
        }
        if entry.is_symlink() {
            #[cfg(target_os = "macos")]
            if let Some(mode) = entry.unix_mode() {
                links.push((target, mode & 0o777));
            }
            continue;
        }
        let modified = entry
            .extra_data_fields()
            .find_map(|field| match field {
                ExtraField::ExtendedTimestamp(stamp) => stamp.mod_time(),
                _ => None,
            })
            .map(|secs| UNIX_EPOCH + Duration::from_secs(u64::from(secs)))
            .or_else(|| entry.last_modified().and_then(local_time));
        let mode = if entry.system() == System::Dos {
            let base = if entry.is_dir() { 0o777 } else { 0o666 };
            let mask = if entry.external_attributes() & 1 != 0 {
                0o555
            } else {
                0o777
            };
            Some(base & default_mode & mask)
        } else if name.as_os_str().is_empty() {
            // The extractor leaves permissions of the destination itself alone.
            entry.unix_mode().map(|mode| mode & 0o777)
        } else {
            None
        };
        metadata.push(Metadata {
            path: target,
            modified,
            mode,
        });
    }
    archive.extract_unwrapped_root_dir(payload, |_| true)?;
    // macOS treats link permissions separately. O_SYMLINK opens the link
    // itself even when the target does not exist.
    #[cfg(target_os = "macos")]
    for (path, mode) in links {
        let link = File::options()
            .read(true)
            .custom_flags(libc::O_SYMLINK)
            .open(path)?;
        link.set_permissions(fs::Permissions::from_mode(mode))?;
    }
    // Restore children before read-only or non-searchable directories.
    metadata.sort_unstable_by(|a, b| b.path.cmp(&a.path));
    for item in metadata {
        if let Some(time) = item.modified {
            fs::set_times_nofollow(&item.path, FileTimes::new().set_modified(time))?;
        }
        if let Some(mode) = item.mode {
            let file = File::options()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&item.path)?;
            file.set_permissions(fs::Permissions::from_mode(mode))?;
        }
    }
    Ok(())
}
