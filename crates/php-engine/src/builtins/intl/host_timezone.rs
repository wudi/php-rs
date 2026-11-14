//! Host timezone discovery for IntlTimeZone::createDefault().

use std::sync::LazyLock;

pub(super) struct HostZone {
    pub id: Vec<u8>,
    pub raw_offset: i32,
}

pub(super) static DEFAULT: LazyLock<HostZone> = LazyLock::new(detect);

/// Calendar/formatter creation initializes ICU's process default even when
/// the caller supplies an explicit timezone.
pub(super) fn initialize() {
    LazyLock::force(&DEFAULT);
}

fn strip_zone_prefix(id: &[u8]) -> &[u8] {
    id.strip_prefix(b"posix/")
        .or_else(|| id.strip_prefix(b"right/"))
        .unwrap_or(id)
}

fn looks_like_zone_id(id: &[u8]) -> bool {
    if matches!(id, b"PST8PDT" | b"MST7MDT" | b"CST6CDT" | b"EST5EDT") {
        return true;
    }
    let suffix = id
        .iter()
        .position(|b| b.is_ascii_digit() || *b == b',')
        .map_or(&[][..], |pos| &id[pos..]);
    suffix.len() <= 2 && suffix.iter().all(u8::is_ascii_digit)
}

#[cfg(unix)]
fn detect() -> HostZone {
    use std::ffi::CStr;

    unsafe extern "C" {
        fn tzset();
        static timezone: libc::c_long;
        static tzname: [*const libc::c_char; 2];
    }

    let _guard = crate::builtins::errfuncs::env_lock();
    // These globals belong to the system TZ implementation and are read
    // while PHP's process-environment lock is held.
    let raw_offset = unsafe {
        tzset();
        (timezone as i32).wrapping_mul(-1000)
    };
    let env_id = std::env::var_os("TZ");
    if let Some(id) = env_id.as_ref().map(|id| id.as_encoded_bytes()) {
        let id = id.strip_prefix(b":").unwrap_or(id);
        if looks_like_zone_id(id) {
            let id = strip_zone_prefix(id);
            // The macOS reference keeps a literal absolute TZ path. Linux
            // also recognizes zoneinfo paths as conventional system IDs.
            #[cfg(target_os = "linux")]
            let id = zoneinfo_path_id(id).unwrap_or(id);
            return HostZone {
                id: id.to_vec(),
                raw_offset,
            };
        }
    }
    let localtime = "/etc/localtime";
    for path in [
        std::fs::canonicalize(localtime),
        std::fs::read_link(localtime),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(id) = zoneinfo_path_id(path.as_os_str().as_encoded_bytes())
            && id != b"posixrules"
        {
            return HostZone {
                id: id.to_vec(),
                raw_offset,
            };
        }
    }

    let id = unsafe {
        if tzname[0].is_null() {
            Vec::new()
        } else {
            CStr::from_ptr(tzname[0]).to_bytes().to_vec()
        }
    };
    HostZone { id, raw_offset }
}

#[cfg(unix)]
fn zoneinfo_path_id(path: &[u8]) -> Option<&[u8]> {
    let marker = b"/zoneinfo/";
    let pos = path.windows(marker.len()).position(|part| part == marker)?;
    let id = strip_zone_prefix(&path[pos + marker.len()..]);
    looks_like_zone_id(id).then_some(id)
}

#[cfg(not(unix))]
fn detect() -> HostZone {
    HostZone {
        id: Vec::new(),
        raw_offset: 0,
    }
}
