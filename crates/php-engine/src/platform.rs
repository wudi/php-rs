//! OS limits and platform operations used by the engine.

#[cfg(not(target_os = "wasi"))]
pub(crate) use std::os::unix::ffi::{OsStrExt, OsStringExt};
#[cfg(target_os = "wasi")]
pub(crate) use std::os::wasi::ffi::{OsStrExt, OsStringExt};

#[cfg(not(target_os = "wasi"))]
pub(crate) const PATH_MAX: libc::c_int = libc::PATH_MAX;
#[cfg(target_os = "wasi")]
pub(crate) const PATH_MAX: libc::c_int = 4096;

pub(crate) fn uid() -> u32 {
    #[cfg(not(target_os = "wasi"))]
    {
        unsafe { libc::getuid() }
    }
    #[cfg(target_os = "wasi")]
    {
        0
    }
}

pub(crate) fn gid() -> u32 {
    #[cfg(not(target_os = "wasi"))]
    {
        unsafe { libc::getgid() }
    }
    #[cfg(target_os = "wasi")]
    {
        0
    }
}

#[cfg(not(target_os = "wasi"))]
pub(crate) const STDIO_BUFFER_SIZE: i64 = libc::BUFSIZ as i64;
#[cfg(target_os = "wasi")]
pub(crate) const STDIO_BUFFER_SIZE: i64 = 1024;

pub(crate) fn open_with_mode(
    options: &mut std::fs::OpenOptions,
    path: &std::ffi::OsStr,
    _mode: u32,
) -> std::io::Result<std::fs::File> {
    #[cfg(not(target_os = "wasi"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(_mode);
    }
    options.open(path)
}

pub(crate) fn metadata_mode(md: &std::fs::Metadata) -> u32 {
    #[cfg(not(target_os = "wasi"))]
    {
        use std::os::unix::fs::MetadataExt;
        md.mode()
    }
    #[cfg(target_os = "wasi")]
    {
        let ty = md.file_type();
        let (kind, mode) = if ty.is_dir() {
            (libc::S_IFDIR, 0o777)
        } else if ty.is_symlink() {
            (libc::S_IFLNK, 0o777)
        } else {
            (libc::S_IFREG, 0o666)
        };
        kind | mode
    }
}

#[cfg(target_os = "wasi")]
pub(crate) fn unix_time(time: std::time::SystemTime) -> (i64, i64) {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => (
            duration.as_secs() as i64,
            i64::from(duration.subsec_nanos()),
        ),
        Err(error) => {
            let duration = error.duration();
            let seconds = -(duration.as_secs() as i64);
            let nanos = i64::from(duration.subsec_nanos());
            if nanos == 0 {
                (seconds, 0)
            } else {
                (seconds - 1, 1_000_000_000 - nanos)
            }
        }
    }
}

pub(crate) fn set_file_times(
    path: &std::ffi::OsStr,
    atime: i64,
    mtime: i64,
) -> std::io::Result<()> {
    #[cfg(not(target_os = "wasi"))]
    {
        let path = std::ffi::CString::new(path.as_bytes())?;
        let times = [
            libc::timeval {
                tv_sec: atime,
                tv_usec: 0,
            },
            libc::timeval {
                tv_sec: mtime,
                tv_usec: 0,
            },
        ];
        if unsafe { libc::utimes(path.as_ptr(), times.as_ptr()) } == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
    #[cfg(target_os = "wasi")]
    {
        use std::time::{Duration, UNIX_EPOCH};
        let time = |seconds: i64| {
            let duration = Duration::from_secs(seconds.unsigned_abs());
            if seconds < 0 {
                UNIX_EPOCH.checked_sub(duration)
            } else {
                UNIX_EPOCH.checked_add(duration)
            }
            .ok_or(std::io::ErrorKind::InvalidInput)
        };
        let file = std::fs::File::open(path)?;
        file.set_times(
            std::fs::FileTimes::new()
                .set_accessed(time(atime)?)
                .set_modified(time(mtime)?),
        )
    }
}

pub(crate) fn process_id() -> u32 {
    #[cfg(not(target_os = "wasi"))]
    {
        std::process::id()
    }
    #[cfg(target_os = "wasi")]
    {
        0
    }
}

pub(crate) fn symlink(target: &std::ffi::OsStr, link: &std::ffi::OsStr) -> std::io::Result<()> {
    #[cfg(not(target_os = "wasi"))]
    {
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(target_os = "wasi")]
    {
        let target = std::ffi::CString::new(target.as_bytes())?;
        let link = std::ffi::CString::new(link.as_bytes())?;
        if unsafe { libc::symlink(target.as_ptr(), link.as_ptr()) } == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
}
