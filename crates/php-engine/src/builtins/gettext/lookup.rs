//! Resolve the current category and GNU LANGUAGE search list on each lookup.
//! Bindings and parsed catalogs live on the VM, including across fiber switches.

use super::{State, catalog::Catalog};
use crate::builtins::{errfuncs, fs::os_path, locale};
use crate::vm::Vm;
use std::ffi::CStr;
use std::path::{Path, PathBuf};

pub(super) fn default_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        // Keep the default catalog location of existing Homebrew installs.
        // Only the directory is optional; no runtime library is loaded.
        for prefix in ["/opt/homebrew/opt/gettext", "/usr/local/opt/gettext"] {
            if let Ok(path) = std::fs::canonicalize(prefix) {
                return path.join("share/locale");
            }
        }
        PathBuf::from("/usr/local/share/locale")
    }
    #[cfg(not(target_os = "macos"))]
    PathBuf::from("/usr/share/locale")
}

fn category_name(category: i32) -> Option<&'static str> {
    Some(match category {
        libc::LC_MESSAGES => "LC_MESSAGES",
        libc::LC_CTYPE => "LC_CTYPE",
        libc::LC_TIME => "LC_TIME",
        libc::LC_NUMERIC => "LC_NUMERIC",
        libc::LC_MONETARY => "LC_MONETARY",
        libc::LC_COLLATE => "LC_COLLATE",
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        libc::LC_PAPER => "LC_PAPER",
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        libc::LC_NAME => "LC_NAME",
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        libc::LC_ADDRESS => "LC_ADDRESS",
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        libc::LC_TELEPHONE => "LC_TELEPHONE",
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        libc::LC_MEASUREMENT => "LC_MEASUREMENT",
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        libc::LC_IDENTIFICATION => "LC_IDENTIFICATION",
        _ => return None,
    })
}

fn env(name: &str) -> Option<Vec<u8>> {
    let value = std::env::var_os(name)?;
    (!value.is_empty()).then(|| value.into_encoded_bytes())
}

fn languages(category: i32, name: &str) -> Option<Vec<u8>> {
    // GNU gettext on Darwin takes the locale from the environment, whereas
    // glibc uses the live setlocale category, including after an in-script change.
    #[cfg(target_os = "macos")]
    let current = {
        let _guard = errfuncs::env_lock();
        ["LC_ALL", name, "LANG"].into_iter().find_map(env)
    };
    #[cfg(not(target_os = "macos"))]
    let current: Option<Vec<u8>> = {
        let _ = name;
        None
    };
    let current = current.or_else(|| {
        let _guard = locale::locale_lock();
        // SAFETY: a null locale queries an existing category. Copy the shared
        // result before releasing the process-wide locale lock.
        let p = unsafe { libc::setlocale(category, std::ptr::null()) };
        (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_bytes().to_vec())
    })?;
    if untranslated(&current) {
        return None;
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if current.starts_with(b"C.") {
        // Since glibc 2.39, dcigettext ignores LANGUAGE for C.<encoding>
        // but still looks up catalogs for the current locale (BZ 16621).
        static IGNORE_LANGUAGE: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
            crate::builtins::funcs::version_cmp(locale::glibc_version(), b"2.39") >= 0
        });
        if *IGNORE_LANGUAGE {
            return Some(current);
        }
    }
    let _guard = errfuncs::env_lock();
    Some(env("LANGUAGE").unwrap_or(current))
}

fn untranslated(name: &[u8]) -> bool {
    matches!(name, b"C" | b"POSIX") || (cfg!(target_os = "macos") && name.starts_with(b"C."))
}

fn output_charset() -> Vec<u8> {
    {
        let _guard = errfuncs::env_lock();
        if let Some(name) = env("OUTPUT_CHARSET") {
            return name;
        }
    }
    let _guard = locale::locale_lock();
    // SAFETY: CODESET is a valid langinfo item. Copy while locked.
    let p = unsafe { libc::nl_langinfo(libc::CODESET) };
    if p.is_null() {
        return Vec::new();
    }
    unsafe { CStr::from_ptr(p) }.to_bytes().to_vec()
}

fn split_suffix(name: &[u8], sep: u8) -> (&[u8], &[u8]) {
    name.split_at(name.iter().position(|&b| b == sep).unwrap_or(name.len()))
}

/// Try the original then normalized codeset spelling. Drop the codeset before
/// the territory and keep the modifier until all modified forms are exhausted.
fn candidates(name: &[u8]) -> Vec<Vec<u8>> {
    let (base, modifier) = split_suffix(name, b'@');
    let (base, encoding) = split_suffix(base, b'.');
    let (language, territory) = split_suffix(base, b'_');
    let mut normalized = vec![b'.'];
    normalized.extend(
        encoding
            .iter()
            .filter(|b| b.is_ascii_alphanumeric())
            .map(u8::to_ascii_lowercase),
    );
    if normalized.len() > 1 && normalized[1..].iter().all(u8::is_ascii_digit) {
        normalized.splice(1..1, *b"iso");
    }
    let mut out = Vec::new();
    for suffix in [modifier, b""]
        .into_iter()
        .take(1 + usize::from(!modifier.is_empty()))
    {
        for region in [territory, b""]
            .into_iter()
            .take(1 + usize::from(!territory.is_empty()))
        {
            if !encoding.is_empty() {
                out.push([language, region, encoding, suffix].concat());
                if normalized != encoding && normalized.len() > 1 {
                    out.push([language, region, &normalized, suffix].concat());
                }
            }
            out.push([language, region, suffix].concat());
        }
    }
    out
}

impl State {
    fn catalog(&mut self, path: &Path) -> Option<&Catalog> {
        if !self.catalogs.contains_key(path) {
            if !path.is_file() {
                return None;
            }
            let catalog = Catalog::parse(std::fs::read(path).ok()?)?;
            self.catalogs.insert(path.to_owned(), catalog);
        }
        self.catalogs.get(path)
    }
}

pub(super) fn translate(
    vm: &mut Vm,
    domain: &[u8],
    category: i32,
    key: &[u8],
    count: Option<u64>,
) -> Option<Vec<u8>> {
    let name = category_name(category)?;
    let languages = languages(category, name)?;
    let binding = vm.ext.gettext.bindings.get(domain);
    let dir = binding
        .and_then(|b| b.dir.clone())
        .unwrap_or_else(default_dir);
    let codeset = binding
        .and_then(|b| b.codeset.clone())
        .unwrap_or_else(output_charset);
    let file = [domain, b".mo"].concat();
    if file.contains(&b'/') {
        return None;
    }
    for language in languages.split(|&b| b == b':') {
        if untranslated(language) {
            break;
        }
        if language.is_empty() || language.contains(&b'/') || language.len() > 255 {
            continue;
        }
        for locale in candidates(language) {
            if matches!(locale.as_slice(), b"" | b"." | b"..") {
                continue;
            }
            let path = dir.join(os_path(&locale)).join(name).join(os_path(&file));
            if !crate::sandbox::check_fs(vm, path.as_os_str().as_encoded_bytes(), false) {
                return None;
            }
            if let Some(catalog) = vm.ext.gettext.catalog(&path)
                && let Some(text) = catalog.translate(key, count, &codeset)
            {
                return Some(text);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_fallback_order() {
        assert_eq!(
            candidates(b"fr_CA.UTF-8"),
            [
                "fr_CA.UTF-8",
                "fr_CA.utf8",
                "fr_CA",
                "fr.UTF-8",
                "fr.utf8",
                "fr"
            ]
            .map(|s| s.as_bytes().to_vec())
        );
        assert_eq!(
            candidates(b"de_DE@euro"),
            ["de_DE@euro", "de@euro", "de_DE", "de"].map(|s| s.as_bytes().to_vec())
        );
    }
}
