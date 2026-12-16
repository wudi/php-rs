//! ext/standard/file.c, filestat.c, string.c (path functions), dir.c.

use crate::args::{Argument, Arguments as CallArgs};
use std::borrow::Cow;
#[cfg(not(target_os = "wasi"))]
use std::os::unix::ffi::{OsStrExt, OsStringExt};
#[cfg(not(target_os = "wasi"))]
use std::os::unix::fs::MetadataExt;
#[cfg(target_os = "wasi")]
use std::os::wasi::ffi::{OsStrExt, OsStringExt};

use super::{arg, has_arg};
use crate::array::{Key, ZArray};
use crate::byte_buffer::ByteBuffer;
use crate::resource::{ResourceKind, Stream, StreamData, make_resource, stream_of};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

// Open directory handles (dir.c): the entry list for each resource id.
// Thread-local, not process-global: resource ids restart at 1 for every `Vm`,
// so a shared table would let two workers (or two requests on one worker)
// see each other's handles under the same id.
thread_local! {
    static DIRS: std::cell::RefCell<std::collections::HashMap<i64, DirData>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

fn with_dirs<R>(f: impl FnOnce(&mut std::collections::HashMap<i64, DirData>) -> R) -> R {
    DIRS.with(|d| f(&mut d.borrow_mut()))
}

// `DIRG(default_dir)`: the handle opendir()/dir() opened last, which a null
// argument falls back to. It holds a reference, as `php_set_default_dir`
// does (dir.c:62).
thread_local! {
    static DEFAULT_DIR: std::cell::RefCell<Option<Zval>> = const { std::cell::RefCell::new(None) };
}

/// Drop a finished request's directory handles (`reset_thread_state`).
pub fn reset_dirs() {
    DIRS.with(|d| d.borrow_mut().clear());
    DEFAULT_DIR.with(|d| *d.borrow_mut() = None);
}

/// `Zval::Arr` from a freshly built array.
fn arr(a: ZArray) -> Zval {
    Zval::from(a)
}

/// `strerror` text, which is what PHP prints (Rust's adds "(os error N)").
/// Thread-safe via `strerror_r` (see `streams::os_error_text`).
fn os_error_text(code: i32) -> String {
    crate::builtins::streams::os_error_text(code)
}

fn path_bytes(vm: &Vm, v: &Zval) -> Vec<u8> {
    vm.zval_to_bytes_silent(v)
}

pub(crate) fn os_path(b: &[u8]) -> &std::ffi::OsStr {
    std::ffi::OsStr::from_bytes(b)
}

/// `php_check_open_basedir_ex(path, warn)`: when open_basedir is set, `path`
/// must resolve inside one of the allowed prefixes; on violation warn when
/// asked to and return true.
pub(crate) fn check_open_basedir_ex(vm: &mut Vm, path: &[u8], warn: bool) -> bool {
    match open_basedir_violation(vm, path) {
        Some(msg) => {
            if warn {
                vm.warn(msg);
            }
            true
        }
        None => false,
    }
}

/// The warn-always form.
pub(crate) fn check_open_basedir(vm: &mut Vm, path: &[u8]) -> bool {
    check_open_basedir_ex(vm, path, true)
}

/// `check_open_basedir` quoting `func` instead of the active frame. Include
/// and require report themselves, not the caller that reached the opcode.
pub(crate) fn check_open_basedir_named(vm: &mut Vm, path: &[u8], func: &str) -> bool {
    match open_basedir_violation_named(vm, path, func) {
        Some(msg) => {
            vm.warn(msg);
            true
        }
        None => false,
    }
}

/// The warning `check_open_basedir` would emit, without emitting it (PDO
/// chains it as the previous exception of the driver's own error).
pub(crate) fn open_basedir_violation(vm: &Vm, path: &[u8]) -> Option<String> {
    let func = vm.current_function_name();
    open_basedir_violation_named(vm, path, &func)
}

/// Same check, with the docref name include/require use instead of the
/// caller (`php_error_docref` during `INCLUDE_OR_EVAL`).
pub(crate) fn open_basedir_violation_named(vm: &Vm, path: &[u8], func: &str) -> Option<String> {
    let detail = open_basedir_detail(vm, path)?;
    Some(format!("{func}(): {detail}"))
}

/// The text after the `func(): ` prefix. `None` means the path is allowed
/// (or open_basedir is empty).
pub(crate) fn open_basedir_detail(vm: &Vm, path: &[u8]) -> Option<String> {
    // Prefer the expanded form left behind by ini_set().
    let bd = vm
        .open_basedir_expanded
        .as_deref()
        .filter(|value| !value.is_empty())
        .or_else(|| vm.ini.get(b"open_basedir".as_slice()).map(ZStr::as_bytes))
        .filter(|value| !value.is_empty())?;
    let maxpathlen = crate::platform::PATH_MAX as usize;
    if path.len() > maxpathlen - 1 {
        return Some(format!(
            "File name is longer than the maximum allowed path length on this platform ({maxpathlen}): {}",
            String::from_utf8_lossy(path)
        ));
    }
    // `php_check_specific_open_basedir`: expand the path (relative ones gain
    // the cwd first, missing components are kept), then require it to sit
    // under an expanded basedir entry (fopen_wrappers.c:142)
    let resolved = expand_filepath(vm, path, None).unwrap_or_default();
    for base in bd.split(|&b| b == b':') {
        // expand_filepath resolves a relative entry (and an empty one, which
        // PHP's loop treats as one) against the cwd; without this a basedir
        // like "." expanded to "/" and allowed everything
        let base = abs_path(vm, base);
        let Some(expanded) = expand_kept_tail(&base, 0) else {
            continue;
        };
        let mut prefix = expanded.clone();
        if prefix.last() != Some(&b'/') {
            prefix.push(b'/');
        }
        // a path equal to the basedir is inside it (fopen_wrappers.c:270)
        if resolved.starts_with(&prefix) || resolved == expanded {
            return None;
        }
    }
    Some(format!(
        "open_basedir restriction in effect. File({}) is not within the allowed path(s): ({})",
        String::from_utf8_lossy(path),
        String::from_utf8_lossy(bd)
    ))
}

/// PHP resolves relative paths against the VM cwd, not the process cwd.
pub(crate) fn abs_path(vm: &Vm, p: &[u8]) -> Vec<u8> {
    abs_path_from(&vm.cwd, p)
}

/// `abs_path` against an explicit cwd (the phar cache is consulted without a
/// `&Vm`).
pub(crate) fn abs_path_from(cwd: &[u8], p: &[u8]) -> Vec<u8> {
    absolute_path(cwd, p).into_owned()
}

fn absolute_path<'a>(cwd: &[u8], p: &'a [u8]) -> Cow<'a, [u8]> {
    // the plain-files wrapper drops a file:// prefix before syscalls
    let p = match p.len() >= 7 && p[..7].eq_ignore_ascii_case(b"file://") {
        true => &p[7..],
        false => p,
    };
    // "" reaches the kernel as "" (ENOENT) for every syscall caller; only
    // realpath() gives it cwd meaning (VCWD_REALPATH), so it does that itself
    if p.is_empty() {
        return Cow::Borrowed(p);
    }
    if p.starts_with(b"/") {
        Cow::Borrowed(p)
    } else {
        let mut out = cwd.to_vec();
        if !out.ends_with(b"/") {
            out.push(b'/');
        }
        out.extend_from_slice(p);
        Cow::Owned(out)
    }
}

// ---- Group A: path strings (string.c:php_basename, compile.c:dirname) ----

/// php_basename (string.c:1368), ASCII-compatible locale path only.
pub(crate) fn php_basename(s: &[u8], suffix: &[u8]) -> Vec<u8> {
    basename_slice(s, suffix).to_vec()
}

fn basename_slice<'a>(s: &'a [u8], suffix: &[u8]) -> &'a [u8] {
    if s.is_empty() {
        return b"";
    }
    let mut end = s.len() - 1;
    while end > 0 && s[end] == b'/' {
        end -= 1;
    }
    if s[end] == b'/' {
        return b"";
    }
    end += 1;
    let mut start = end;
    while start > 0 && s[start - 1] != b'/' {
        start -= 1;
    }
    if !suffix.is_empty() && suffix.len() < end - start && s[start..end].ends_with(suffix) {
        end -= suffix.len();
    }
    &s[start..end]
}

/// dirname (compile.c:2177): mutates `path` in place and returns the
/// new length. One level only; the caller loops for `$levels`.
pub(crate) fn dirname_in_place(path: &mut Vec<u8>) -> usize {
    let len = path.len();
    if len == 0 {
        return 0;
    }
    let mut end = len - 1;
    while path[end] == b'/' {
        if end == 0 {
            path.truncate(1);
            return 1;
        }
        end -= 1;
    }
    while path[end] != b'/' {
        if end == 0 {
            path[0] = b'.';
            path.truncate(1);
            return 1;
        }
        end -= 1;
    }
    while path[end] == b'/' {
        if end == 0 {
            path.truncate(1);
            return 1;
        }
        end -= 1;
    }
    path.truncate(end + 1);
    end + 1
}

fn basename(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let path = path_bytes(vm, &arg(args, 0));
    let suffix = if has_arg(args, 1) {
        path_bytes(vm, &arg(args, 1))
    } else {
        Vec::new()
    };
    Zval::Str(ZStr::new(php_basename(&path, &suffix)))
}

fn dirname(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mut path = path_bytes(vm, &arg(args, 0));
    let levels = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        1
    };
    if levels < 1 {
        vm.arg_value_error(2, "must be greater than or equal to 1");
        return Zval::Null;
    }
    let mut left = levels;
    loop {
        let before = path.len();
        dirname_in_place(&mut path);
        left -= 1;
        // string.c:1533: stop once a level removed nothing
        if path.len() >= before || left == 0 {
            break;
        }
    }
    Zval::Str(ZStr::new(path))
}

fn pathinfo(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let path = stat_path(vm, args);
    let opt = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        15
    };
    let base = basename_slice(&path, b"");
    if matches!(opt, 2 | 4 | 8) {
        let part = match opt {
            2 => Some(base),
            4 => memchr::memrchr(b'.', base).map(|dot| &base[dot + 1..]),
            _ => Some(&base[..memchr::memrchr(b'.', base).unwrap_or(base.len())]),
        };
        return part.map_or_else(Zval::empty_str, |part| Zval::Str(ZStr::from_slice(part)));
    }
    let mut a = ZArray::new();
    if opt & 1 != 0 {
        // string.c:1606: an empty dirname (the path itself is empty) is omitted
        let mut d = path.to_vec();
        dirname_in_place(&mut d);
        if !d.is_empty() {
            a.set(Key::from_bytes(b"dirname"), Zval::Str(ZStr::new(d)));
        }
    }
    if opt & 2 != 0 {
        a.set(
            Key::from_bytes(b"basename"),
            Zval::Str(ZStr::from_slice(base)),
        );
    }
    if opt & 4 != 0
        && let Some(dot) = base.iter().rposition(|&c| c == b'.')
    {
        a.set(
            Key::from_bytes(b"extension"),
            Zval::Str(ZStr::from_slice(&base[dot + 1..])),
        );
    }
    if opt & 8 != 0 {
        let idx = base.iter().rposition(|&c| c == b'.').unwrap_or(base.len());
        a.set(
            Key::from_bytes(b"filename"),
            Zval::Str(ZStr::from_slice(&base[..idx])),
        );
    }
    if opt == 15 {
        return arr(a);
    }
    // string.c:1656: a single flag returns the first element, or ""
    a.iter()
        .next()
        .map(|(_, v)| v.clone())
        .unwrap_or_else(Zval::empty_str)
}

struct RealpathCacheEntry {
    resolved: Vec<u8>,
    is_dir: bool,
    expires: i64,
}

#[derive(Default)]
pub(crate) struct RealpathCache {
    entries: indexmap::IndexMap<Vec<u8>, RealpathCacheEntry>,
    bytes: usize,
}

impl RealpathCache {
    // virtual_cwd.c:391 counts the bucket and NUL-terminated path. Identical
    // names share their storage in the reported size.
    fn cost(path: &[u8], resolved: &[u8]) -> usize {
        48 + path.len()
            + 1
            + if path == resolved {
                0
            } else {
                resolved.len() + 1
            }
    }

    fn remove(&mut self, path: &[u8]) {
        if let Some(entry) = self.entries.shift_remove(path) {
            self.bytes -= Self::cost(path, &entry.resolved);
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }
}

fn realpath_cache_limit(vm: &Vm) -> usize {
    if vm
        .open_basedir_expanded
        .as_ref()
        .is_some_and(|s| !s.is_empty())
        || vm
            .ini
            .get(b"open_basedir".as_slice())
            .is_some_and(|s| !s.is_empty())
    {
        return 0;
    }
    vm.ini
        .get(b"realpath_cache_size".as_slice())
        .map(|v| super::errfuncs::parse_quantity(v).0.max(0) as usize)
        .unwrap_or(4 * 1024 * 1024)
}

fn realpath_cache_ttl(vm: &Vm) -> i64 {
    vm.ini
        .get(b"realpath_cache_ttl".as_slice())
        .map_or(120, |v| crate::vm::ops::to_long(&Zval::Str(v.clone())))
}

fn cached_path<'a>(vm: &'a Vm, path: &[u8], now: i64) -> Option<&'a RealpathCacheEntry> {
    vm.realpath_cache
        .entries
        .get(path)
        .filter(|e| e.expires >= now || realpath_cache_ttl(vm) == 0)
}

/// The main script is opened under its supplied name. A directory link or
/// a ".." component can give that name different realpath cache keys.
pub(crate) fn cache_main_script(vm: &mut Vm, supplied: &[u8], canonical: &[u8]) {
    let full = absolute_path(&vm.cwd, supplied);
    if full == canonical || vm.sandbox.is_some() {
        cache_opened_script(vm, canonical);
    } else if realpath_cache_limit(vm) != 0 {
        let _ = request_realpath(vm, &full);
    }
}

/// The host already opened a canonical script name. Reuse that result
/// when seeding its path and ancestors instead of repeating the stat walk.
pub(crate) fn cache_opened_script(vm: &mut Vm, path: &[u8]) {
    let limit = realpath_cache_limit(vm);
    if limit == 0 {
        return;
    }
    let now = crate::builtins::datetime::now_secs();
    if cached_path(vm, path, now).is_some() {
        return;
    }
    for slash in memchr::memchr_iter(b'/', path).filter(|&i| i != 0) {
        let prefix = &path[..slash];
        realpath_cache_store(vm, prefix, prefix, true, now, limit);
    }
    realpath_cache_store(vm, path, path, false, now, limit);
}

fn realpath_cache_store(
    vm: &mut Vm,
    path: &[u8],
    resolved: &[u8],
    is_dir: bool,
    now: i64,
    limit: usize,
) {
    // Do not extend an existing parent's lifetime on each child lookup.
    if limit == 0 || cached_path(vm, path, now).is_some() {
        return;
    }
    vm.realpath_cache.remove(path);
    let bytes = RealpathCache::cost(path, resolved);
    if vm.realpath_cache.bytes.saturating_add(bytes) > limit {
        return;
    }
    let expires = now.saturating_add(realpath_cache_ttl(vm));
    vm.realpath_cache.entries.insert(
        path.to_vec(),
        RealpathCacheEntry {
            resolved: resolved.to_vec(),
            is_dir,
            expires,
        },
    );
    vm.realpath_cache.bytes += bytes;
}

/// `realpath_cache_get()` (filestat.c:1109).
fn realpath_cache_get(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let mut out = ZArray::new();
    // Buckets are visited in ascending order, newest collision first.
    let mut entries: Vec<_> = vm.realpath_cache.entries.iter().rev().collect();
    entries.sort_by_cached_key(|(path, _)| realpath_cache_key(path) % 1024);
    for (path, entry) in entries {
        let mut e = ZArray::new();
        // the bucket key is FNV-1a over the requested path
        let key = realpath_cache_key(path);
        // filestat.c:1119 reports an unsigned key as a long, or a double when
        // it does not fit (PHP integers are 64-bit here, so the value always fits)
        if key <= i64::MAX as u64 {
            e.set(Key::from("key"), Zval::Long(key as i64));
        } else {
            e.set(Key::from("key"), Zval::Double(key as f64));
        }
        e.set(Key::from("is_dir"), Zval::Bool(entry.is_dir));
        e.set(
            Key::from("realpath"),
            Zval::Str(ZStr::new(entry.resolved.clone())),
        );
        e.set(Key::from("expires"), Zval::Long(entry.expires));
        out.set(Key::from_bytes(path), Zval::arr(e));
    }
    Zval::arr(out)
}

/// `realpath_cache_key` (virtual_cwd.c:331): 64-bit FNV-1a.
fn realpath_cache_key(path: &[u8]) -> u64 {
    let mut h: u64 = 2166136261;
    for &b in path {
        h = h.wrapping_mul(16777619);
        h ^= b as u64;
    }
    h
}

fn realpath_cache_size(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::Long(vm.realpath_cache.bytes as i64)
}

/// Resolve local paths through the same request cache used by realpath().
pub(crate) fn request_realpath(vm: &mut Vm, full: &[u8]) -> Option<Vec<u8>> {
    let limit = realpath_cache_limit(vm);
    if limit == 0 || !full.starts_with(b"/") || vm.sandbox.is_some() {
        return tsrm_realpath(full);
    }
    let now = crate::builtins::datetime::now_secs();
    resolve_request_path(vm, full, now, limit, 0, false).map(|(path, _)| path)
}

// virtual_cwd.c:502-996 looks up the requested spelling before walking its
// parent. Only a symlink starts another walk. Ordinary components use an
// explicit stack so deep paths don't consume the interpreter's native stack.
fn resolve_request_path(
    vm: &mut Vm,
    mut path: &[u8],
    now: i64,
    limit: usize,
    depth: u32,
    mut need_dir: bool,
) -> Option<(Vec<u8>, bool)> {
    let original_len = path.len();
    enum Step<'a> {
        Parent,
        Append {
            key: &'a [u8],
            name: &'a [u8],
            is_dir: bool,
        },
    }
    let mut steps = smallvec::SmallVec::<[Step<'_>; 4]>::new();
    let (mut resolved, mut is_dir) = loop {
        if path.len() <= 1 {
            break (b"/".to_vec(), true);
        }
        let slash = memchr::memrchr(b'/', path)?;
        let name = &path[slash + 1..];
        let parent = &path[..slash];
        if matches!(name, b"" | b"." | b"..") {
            if name == b".." {
                // Pop only after resolving the preceding directory and any links.
                steps.push(Step::Parent);
            }
            path = parent;
            need_dir = true;
            continue;
        }
        if let Some(entry) = cached_path(vm, path, now) {
            if need_dir && !entry.is_dir {
                return None;
            }
            let mut result = Vec::with_capacity(entry.resolved.len() + (original_len - path.len()));
            result.extend_from_slice(&entry.resolved);
            break (result, entry.is_dir);
        }
        vm.realpath_cache.remove(path);
        let meta = std::fs::symlink_metadata(os_path(path)).ok()?;
        if meta.is_symlink() {
            if depth >= 32 {
                return None;
            }
            let target = std::fs::read_link(os_path(path)).ok()?;
            let target = target.as_os_str().as_bytes();
            let joined;
            let next = if target.starts_with(b"/") {
                target
            } else {
                joined = [&path[..=slash], target].concat();
                &joined
            };
            let (result, directory) =
                resolve_request_path(vm, next, now, limit, depth + 1, need_dir)?;
            realpath_cache_store(vm, path, &result, directory, now, limit);
            break (result, directory);
        }
        if need_dir && !meta.is_dir() {
            return None;
        }
        steps.push(Step::Append {
            key: path,
            name,
            is_dir: meta.is_dir(),
        });
        path = parent;
        need_dir = true;
    };
    while let Some(step) = steps.pop() {
        match step {
            Step::Parent => {
                let slash = memchr::memrchr(b'/', &resolved)?;
                resolved.truncate(slash.max(1));
                is_dir = true;
            }
            Step::Append {
                key,
                name,
                is_dir: directory,
            } => {
                if resolved.len() > 1 {
                    resolved.push(b'/');
                }
                resolved.extend_from_slice(name);
                is_dir = directory;
                realpath_cache_store(vm, key, &resolved, directory, now, limit);
            }
        }
    }
    Some((resolved, is_dir))
}

fn realpath(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let path = stat_path(vm, args);
    // VCWD_REALPATH resolves "" as the cwd (virtual_cwd.c:virtual_realpath)
    let full = match path.is_empty() {
        true => Cow::Owned(vm.cwd.as_bytes().to_vec()),
        false => absolute_path(&vm.cwd, &path),
    };
    let resolved = if vm.fpm_fast_cache
        && !vm.realpath_cache.entries.contains_key(full.as_ref())
        && let Some(hit) = fast_realpath_lookup_any(full.as_ref())
    {
        hit
    } else {
        request_realpath(vm, &full)
    };
    let Some(resolved) = resolved else {
        // With the cwd deleted, "." keeps its literal meaning (bug #77484).
        return if matches!(path.as_ref(), b"." | b"./") {
            Zval::Str(ZStr::from("."))
        } else {
            Zval::Bool(false)
        };
    };
    // file.c:2134: VCWD_REALPATH runs first, then the resolved path is checked.
    if check_open_basedir(vm, &resolved) {
        return Zval::Bool(false);
    }
    Zval::Str(ZStr::new(resolved))
}

struct FastRealpathEntry {
    resolved: Option<Vec<u8>>,
    expires: std::time::Instant,
}

static FAST_REALPATH_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

struct FastStatEntry {
    stat: Option<StatBuf>,
    checked_at: std::time::Instant,
}

thread_local! {
    static FAST_REALPATH_CACHE: std::cell::RefCell<(u64, crate::array::FastHashMap<Vec<u8>, FastRealpathEntry>)> =
        std::cell::RefCell::new((0, crate::array::FastHashMap::default()));
    static FAST_STAT_CACHE: std::cell::RefCell<(u64, crate::array::FastHashMap<Vec<u8>, FastStatEntry>)> =
        std::cell::RefCell::new((0, crate::array::FastHashMap::default()));
}

pub(crate) fn fast_path_epoch() -> u64 {
    FAST_REALPATH_GEN.load(std::sync::atomic::Ordering::Acquire)
}

pub(crate) fn clear_fast_realpath_cache() {
    FAST_REALPATH_GEN.fetch_add(1, std::sync::atomic::Ordering::Release);
    FAST_REALPATH_CACHE.with(|c| c.borrow_mut().1.clear());
    FAST_STAT_CACHE.with(|c| c.borrow_mut().1.clear());
}

fn fast_stat_lookup(full: &[u8]) -> Option<Option<StatBuf>> {
    let epoch = fast_path_epoch();
    let now = std::time::Instant::now();
    FAST_STAT_CACHE.with(|c| {
        let mut guard = c.borrow_mut();
        if guard.0 != epoch {
            guard.1.clear();
            guard.0 = epoch;
            return None;
        }
        guard
            .1
            .get(full)
            .filter(|e| now.duration_since(e.checked_at) < std::time::Duration::from_secs(2))
            .map(|e| e.stat)
    })
}

fn fast_stat_store(full: Vec<u8>, stat: Option<StatBuf>) {
    let _arena = crate::mem::pause();
    let now = std::time::Instant::now();
    FAST_STAT_CACHE.with(|c| {
        let mut guard = c.borrow_mut();
        if guard.1.len() >= 4096 {
            guard.1.clear();
        }
        guard.1.insert(
            full,
            FastStatEntry {
                stat,
                checked_at: now,
            },
        );
    });
}

fn fast_realpath_lookup_any(path: &[u8]) -> Option<Option<Vec<u8>>> {
    let epoch = fast_path_epoch();
    let now = std::time::Instant::now();
    FAST_REALPATH_CACHE.with(|c| {
        let mut guard = c.borrow_mut();
        if guard.0 != epoch {
            guard.1.clear();
            guard.0 = epoch;
            return None;
        }
        guard
            .1
            .get(path)
            .filter(|e| e.expires > now)
            .map(|e| e.resolved.clone())
    })
}

/// Fast thread-local realpath cache for FPM/server include resolution.
/// Caches resolutions with a short TTL and invalidates on
/// `clearstatcache(true)`, hot reload, and path-mutating filesystem calls.
pub fn tsrm_realpath_cached(path: &[u8]) -> Option<Vec<u8>> {
    if let Some(hit) = fast_realpath_lookup_any(path) {
        return hit;
    }
    let resolved = tsrm_realpath(path);
    let now = std::time::Instant::now();
    let _arena = crate::mem::pause();
    FAST_REALPATH_CACHE.with(|c| {
        let mut guard = c.borrow_mut();
        if guard.1.len() >= 4096 {
            guard.1.clear();
        }
        guard.1.insert(
            path.to_vec(),
            FastRealpathEntry {
                resolved: resolved.clone(),
                expires: now + std::time::Duration::from_secs(2),
            },
        );
    });
    resolved
}

pub fn tsrm_realpath(path: &[u8]) -> Option<Vec<u8>> {
    tsrm_realpath_with_kind(path).map(|(resolved, _)| resolved)
}

fn tsrm_realpath_with_kind(path: &[u8]) -> Option<(Vec<u8>, bool)> {
    fn resolve(comps: &[&[u8]], depth: u32) -> Option<(Vec<u8>, bool)> {
        if depth > 40 {
            return None; // LINK_MAX
        }
        let mut current = b"/".to_vec();
        let mut is_dir = true;
        for (n, comp) in comps.iter().enumerate() {
            if comp.is_empty() || *comp == b"." {
                continue;
            }
            if *comp == b".." {
                let slash = memchr::memrchr(b'/', &current).unwrap_or(0);
                current.truncate(slash.max(1));
                continue;
            }
            let parent_len = current.len();
            if parent_len > 1 {
                current.push(b'/');
            }
            current.extend_from_slice(comp);
            let md = std::fs::symlink_metadata(os_path(&current)).ok()?;
            if md.file_type().is_symlink() {
                let target = std::fs::read_link(os_path(&current)).ok()?;
                let tb = target.as_os_str().as_bytes();
                let joined = if tb.starts_with(b"/") {
                    target.into_os_string().into_vec()
                } else {
                    current.truncate(parent_len + usize::from(parent_len > 1));
                    current.extend_from_slice(tb);
                    current
                };
                let mut rest = split_comps(&joined);
                rest.extend_from_slice(&comps[n + 1..]);
                return resolve(&rest, depth + 1);
            }
            is_dir = md.is_dir();
            // a non-final component must be a directory (cwd.c:940)
            if n + 1 != comps.len() && !is_dir {
                return None;
            }
        }
        Some((current, is_dir))
    }
    let comps = split_comps(path);
    resolve(&comps, 0)
}

fn split_comps(path: &[u8]) -> Vec<&[u8]> {
    path.split(|&b| b == b'/').collect()
}

// ---- Group B: file content (file.c) ----

fn file_get_contents(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mut path = path_bytes(vm, &arg(args, 0));
    // Z_PARAM_PATH: a null byte is a ValueError (API.c:305)
    if path.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Bool(false);
    }
    let use_include_path = has_arg(args, 1) && crate::vm::ops::truthy(&arg(args, 1));
    let intercepted = super::phar::stream::intercepted_file(vm, &path, use_include_path);
    let intercepted_read = intercepted.is_some();
    if let Some(archive_path) = intercepted {
        path = archive_path;
    } else if use_include_path {
        path = vm
            .resolve_include_path(vm.caller_frame_idx(), &path)
            .map(|p| p.as_os_str().as_bytes().to_vec())
            .unwrap_or(path);
    }
    let offset = if has_arg(args, 3) {
        let offset = crate::vm::ops::to_long(&arg(args, 3));
        if intercepted_read {
            offset.max(0)
        } else {
            offset
        }
    } else {
        0
    };
    // $length defaults to null: a filled default must read as "no limit",
    // so check nullness, not presence (file.c: Z_PARAM_LENGTH_OR_NULL)
    let length = if has_arg(args, 4) && !arg(args, 4).is_null() {
        let l = crate::vm::ops::to_long(&arg(args, 4));
        if l < 0 {
            vm.arg_value_error(5, "must be greater than or equal to 0");
            return Zval::Bool(false);
        }
        Some(l as u64)
    } else {
        None
    };
    // the CLI has no request body, so php://input is an empty temp stream
    if path.as_slice().eq_ignore_ascii_case(b"php://input") {
        let body = vm
            .server_request
            .as_ref()
            .map(|r| r.body.clone())
            .unwrap_or_default();
        return Zval::Str(crate::zval::ZStr::new(body));
    }
    let ctx = super::context::resolve(vm, args, 2, false);
    let Some(opened) =
        crate::builtins::streams::open_read_wrapped(vm, &path, "file_get_contents", &Some(ctx))
    else {
        return Zval::Bool(false);
    };
    match opened {
        crate::builtins::streams::OpenedRead::Plain(mut s) => {
            let read = read_body(vm, &mut s, offset, length);
            finish_read(vm, read, offset)
        }
        crate::builtins::streams::OpenedRead::WithResource(r) => {
            // the borrow must end before the close
            let read = {
                let mut s = crate::resource::stream_of_resource(vm, &r).unwrap();
                read_body(vm, &mut s, offset, length)
            };
            // a user filter's stream stays open until the function is done
            // with it, and PHP closes it here rather than at a safepoint
            crate::builtins::streams::close_stream(vm, &r, false);
            finish_read(vm, read, offset)
        }
    }
}

fn finish_read(vm: &mut Vm, read: Result<ByteBuffer, ()>, offset: i64) -> Zval {
    match read {
        Ok(buf) => Zval::Str(ZStr::from_buffer(buf)),
        Err(()) => {
            vm.warn(format!(
                "file_get_contents(): Failed to seek to position {offset} in the stream"
            ));
            Zval::Bool(false)
        }
    }
}

/// The seek and read loop `file_get_contents` runs once the stream is open.
/// `Err(())` is a failed seek, which the caller warns about after closing.
pub(crate) fn read_body(
    vm: &mut Vm,
    s: &mut Stream,
    offset: i64,
    length: Option<u64>,
) -> Result<ByteBuffer, ()> {
    if offset != 0 {
        let whence = if offset > 0 { 0 } else { 2 };
        if !s.seek_sync(offset, whence, vm) {
            return Err(());
        }
    }
    // Keep network streams buffered so reaching EOF dispatches the stream's
    // completion notification. PHP disables buffering only for stdio here.
    if !s.data.is_network() {
        s.chunk_size = 1;
    }
    const CHUNK_SIZE: u64 = 8192;
    let max = length.unwrap_or(u64::MAX);
    if max == 0 {
        return Ok(ByteBuffer::new());
    }
    // _php_stream_copy_to_mem fills the available space before growing it.
    // In particular, a short read leaves only the remaining room for the
    // next read, even if the original buffer was sized for a large file.
    let small_limit = max < 4 * CHUNK_SIZE;
    let mut capacity = if small_limit {
        max
    } else {
        stream_stat(s)
            .filter(|stat| stat.size > 0)
            .map_or(CHUNK_SIZE, |stat| {
                (stat.size as u64)
                    .saturating_sub(s.position.max(0) as u64)
                    .saturating_add(CHUNK_SIZE)
            })
            .min(max)
    };
    let mut buf = ByteBuffer::new();
    // streams.c copy_to_mem: a failed read ends the copy. The notice quotes
    // the size of that one request, so a short success must not shrink it.
    let mut asked = (capacity - buf.len() as u64).min(usize::MAX as u64) as usize;
    while (buf.len() as u64) < max && (!small_limit || !s.eof(vm)) {
        match s.read_some_owned(asked, vm) {
            Some(b) if b.is_empty() => break,
            Some(b) => {
                let n = b.len();
                if buf.is_empty() {
                    buf = b;
                } else {
                    buf.extend_from_slice(&b);
                }
                asked = asked.saturating_sub(n);
            }
            None => break, // copy_to_mem treats a failed read as end of data
        }
        if !small_limit && capacity.saturating_sub(buf.len() as u64) <= CHUNK_SIZE / 4 {
            capacity = capacity.saturating_add(CHUNK_SIZE).min(max);
            asked = (capacity - buf.len() as u64).min(usize::MAX as u64) as usize;
        }
    }
    Ok(buf)
}

fn file_put_contents(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mut path = path_bytes(vm, &arg(args, 0));
    // Z_PARAM_PATH: a null byte is a ValueError (API.c:305)
    if path.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Bool(false);
    }
    if has_arg(args, 2) && crate::vm::ops::to_long(&arg(args, 2)) & 1 != 0 {
        path = vm
            .resolve_include_path(vm.caller_frame_idx(), &path)
            .map(|p| p.as_os_str().as_bytes().to_vec())
            .unwrap_or(path);
    }
    let flags = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2))
    } else {
        0
    };
    let data_arg = arg(args, 1);
    let stream_payload = data_arg.deref();
    // file.c:460: a resource payload must be a stream (TypeError before opening)
    if let Zval::Resource(r) = &stream_payload
        && r.borrow_stream().is_none()
    {
        vm.throw_error(
            "TypeError",
            "file_put_contents(): supplied resource is not a valid stream resource",
        );
        return Zval::Bool(false);
    }
    #[cfg(target_os = "wasi")]
    if flags & 2 != 0 {
        vm.warn("file_put_contents(): Exclusive locks are unavailable on WASI");
        return Zval::Bool(false);
    }
    let append = flags & 8 != 0;
    let shown = String::from_utf8_lossy(&path);
    let ctx = super::context::resolve(vm, args, 3, false);
    let mode: &[u8] = if append { b"ab" } else { b"wb" };
    let Some(mut s) =
        crate::builtins::streams::open_write(vm, &path, mode, "file_put_contents", &Some(ctx))
    else {
        return Zval::Bool(false);
    };
    let result = (|| {
        // LOCK_EX (2): best-effort exclusive lock around the write (file.c)
        #[cfg(not(target_os = "wasi"))]
        if flags & 2 != 0 {
            use std::os::fd::AsRawFd;
            if let StreamData::File(f) = &s.data {
                let _ = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) };
            }
        }
        // file.c:496 copies a stream payload to the end
        if let Zval::Resource(resource) = &stream_payload {
            #[cfg(all(target_os = "linux", feature = "ext-ev"))]
            let mut total = match super::streams::copy_ev_file_range(
                vm,
                resource,
                super::streams::FileCopyTarget::Local(&mut s),
                -1,
            ) {
                super::streams::FileCopy::Complete(total) => return Zval::Long(total),
                super::streams::FileCopy::Buffered(total) => total,
                super::streams::FileCopy::Failed => return Zval::Bool(false),
            };
            #[cfg(not(all(target_os = "linux", feature = "ext-ev")))]
            let mut total = 0i64;
            let Some(mut src) = resource.borrow_stream() else {
                vm.arg_type_error(1, "must be an open stream resource");
                return Zval::Bool(false);
            };
            let mut failed = false;
            loop {
                match src.read_some(8192, vm) {
                    Some(b) if b.is_empty() => break,
                    Some(b) => match crate::builtins::streams::write_stream(
                        vm,
                        &mut s,
                        &b,
                        "file_put_contents",
                    ) {
                        Some(n) if n == b.len() => total += n as i64,
                        _ => {
                            failed = true;
                            break;
                        }
                    },
                    None => {
                        failed = true;
                        break;
                    }
                }
            }
            drop(src);
            return if failed {
                Zval::Bool(false)
            } else {
                Zval::Long(total)
            };
        }
        // file.c:549: the payload is stringified only after the file is open, so
        // a failed __toString still truncates it and then returns false
        let Some(pieces) = put_pieces(vm, &data_arg) else {
            return Zval::Bool(false);
        };
        // file.c:495 writes a string in one php_stream_write and an array one
        // element at a time, with its own warning for each failure shape
        let is_arr = matches!(data_arg.deref(), Zval::Arr(_));
        let mut total = 0i64;
        let mut failed = false;
        for piece in &pieces {
            if piece.is_empty() {
                continue;
            }
            match crate::builtins::streams::write_stream(vm, &mut s, piece, "file_put_contents") {
                Some(n) if n == piece.len() => total += n as i64,
                Some(n) if is_arr => {
                    vm.warn(format!(
                        "file_put_contents(): Failed to write {} bytes to {shown}",
                        piece.len()
                    ));
                    let _ = n;
                    failed = true;
                    break;
                }
                Some(n) => {
                    vm.warn(format!(
                    "file_put_contents(): Only {n} of {} bytes written, possibly out of free disk space",
                    piece.len()
                ));
                    failed = true;
                    break;
                }
                None => {
                    // php_stream_write reports -1 for an unwritable stream; the
                    // array path warns per element, the string path does not
                    if is_arr {
                        vm.warn(format!(
                            "file_put_contents(): Failed to write {} bytes to {shown}",
                            piece.len()
                        ));
                    }
                    failed = true;
                    break;
                }
            }
        }
        if failed {
            Zval::Bool(false)
        } else {
            Zval::Long(total)
        }
    })();
    crate::builtins::streams::close_owned_stream(vm, s);
    result
}

/// The payload pieces file_put_contents writes (file.c:495): one per array
/// element, since each goes through `zval_get_tmp_string` (a nested array
/// warns there) and an object needs `__toString` — a failed cast is a silent
/// false.
fn put_pieces(vm: &mut Vm, v: &Zval) -> Option<Vec<Vec<u8>>> {
    match v.deref() {
        Zval::Arr(a) => {
            let mut out = Vec::new();
            for (_, val) in a.iter() {
                out.push(vm.to_zstr(&val.deref())?.as_bytes().to_vec());
            }
            Some(out)
        }
        Zval::Obj(o) => {
            if let Some(r) = crate::builtins::classes::object_cast_string(vm, &o) {
                Some(r.map(|s| s.as_bytes().to_vec()).into_iter().collect())
            } else if o.ce().magic.tostring.is_some() {
                vm.object_to_string(&o).map(|s| vec![s.as_bytes().to_vec()])
            } else {
                None
            }
        }
        other => vm.to_zstr(&other).map(|s| vec![s.as_bytes().to_vec()]),
    }
}

fn file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mut path = path_bytes(vm, &arg(args, 0));
    let flags = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        0
    };
    // file.c:605: USE_INCLUDE_PATH|IGNORE_NEW_LINES|SKIP_EMPTY_LINES|
    // NO_DEFAULT_CONTEXT (1|2|4|16) is the whole valid set
    if flags & !0x17 != 0 {
        vm.arg_value_error(2, "must be a valid flag value");
        return Zval::Null;
    }
    if flags & 1 != 0 {
        path = vm
            .resolve_include_path(vm.caller_frame_idx(), &path)
            .map(|p| p.as_os_str().as_bytes().to_vec())
            .unwrap_or(path);
    }
    let ctx = super::context::resolve(vm, args, 2, flags & 16 != 0);
    let Some(mut s) = crate::builtins::streams::open_read(vm, &path, "file", &Some(ctx)) else {
        return Zval::Bool(false);
    };
    let mut bytes = Vec::new();
    loop {
        match s.read_some(8192, vm) {
            Some(b) if b.is_empty() => break,
            Some(b) => bytes.extend_from_slice(&b),
            None => break,
        }
    }
    let ignore_nl = flags & 2 != 0;
    let skip_empty = flags & 4 != 0;
    let mut lines = ZArray::new();
    for line in split_lines(&bytes) {
        // file.c:652 only honours SKIP_EMPTY together with IGNORE_NEW_LINES,
        // and the final unterminated line is passed through untrimmed
        let out = if ignore_nl && line.ends_with(b"\n") {
            let l = strip_eol(line);
            if skip_empty && l.is_empty() {
                continue;
            }
            l
        } else {
            line.to_vec()
        };
        lines.push(Zval::Str(ZStr::new(out)));
    }
    arr(lines)
}

// ---- get_meta_tags (file.c:233 + php_next_meta_token at 2137) ----

const META_BUFSIZE: usize = 8192;

#[derive(PartialEq)]
enum MetaTok {
    Eof,
    OpenTag,
    CloseTag,
    Slash,
    Equal,
    Space,
    Id(Vec<u8>),
    Str(Vec<u8>),
    Other,
}

/// `php_meta_tags_data` + `php_next_meta_token`: the HTML tokenizer
/// `get_meta_tags` drives. `ulc`/`lc` are C's one-char pushback.
struct MetaScanner<'a> {
    src: &'a [u8],
    pos: usize,
    eof: bool,
    ulc: bool,
    lc: i32,
    in_meta: bool,
}

impl MetaScanner<'_> {
    fn getc(&mut self) -> i32 {
        if self.pos >= self.src.len() {
            self.eof = true;
            return -1;
        }
        let c = self.src[self.pos];
        self.pos += 1;
        c as i32
    }

    fn token(&mut self) -> MetaTok {
        loop {
            let ch = if self.ulc {
                // a pushed-back char is dropped once the stream is at EOF
                if self.eof {
                    return MetaTok::Eof;
                }
                self.ulc = false;
                self.lc
            } else {
                if self.eof {
                    return MetaTok::Eof;
                }
                let c = self.getc();
                if c == 0 {
                    return MetaTok::Eof; // a NUL byte ends the scan
                }
                c
            };
            match ch as u8 {
                b'<' => return MetaTok::OpenTag,
                b'>' => return MetaTok::CloseTag,
                b'=' => return MetaTok::Equal,
                b'/' => return MetaTok::Slash,
                q @ (b'\'' | b'"') => {
                    let mut buf = Vec::new();
                    let mut ch = 0;
                    while !self.eof {
                        ch = self.getc();
                        if ch == 0 || ch as u8 == q || ch as u8 == b'<' || ch as u8 == b'>' {
                            break;
                        }
                        buf.push(ch as u8);
                        if buf.len() == META_BUFSIZE {
                            break;
                        }
                    }
                    if ch as u8 == b'<' || ch as u8 == b'>' {
                        // was just an apostrophe: the tag char belongs to the caller
                        self.ulc = true;
                        self.lc = ch;
                    }
                    return MetaTok::Str(buf);
                }
                b'\n' | b'\r' | b'\t' => {}
                b' ' => return MetaTok::Space,
                c if c.is_ascii_alphanumeric() => {
                    let mut buf = vec![c];
                    let mut ch = c as i32;
                    while !self.eof {
                        ch = self.getc();
                        let b = ch as u8;
                        if ch == 0
                            || !(b.is_ascii_alphanumeric()
                                || matches!(b, b'-' | b'_' | b'.' | b':'))
                        {
                            break;
                        }
                        buf.push(b);
                        if buf.len() == META_BUFSIZE {
                            break;
                        }
                    }
                    // an identifier ending in a letter or '-' consumed nothing extra
                    if !(ch as u8).is_ascii_alphabetic() && ch as u8 != b'-' {
                        self.ulc = true;
                        self.lc = ch;
                    }
                    return MetaTok::Id(buf);
                }
                _ => return MetaTok::Other,
            }
        }
    }
}

/// `PHP_META_UNSAFE` ".\\+*?[^]$() " and the BC lowercase, cut at the first NUL
/// as `strlen(name)` would.
fn meta_name(t: &[u8]) -> Vec<u8> {
    let t = &t[..t.iter().position(|&b| b == 0).unwrap_or(t.len())];
    t.iter()
        .map(|&b| {
            if b".\\+*?[^]$() ".contains(&b) {
                b'_'
            } else {
                b.to_ascii_lowercase()
            }
        })
        .collect()
}

fn get_meta_tags(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let path = path_bytes(vm, &arg(args, 0));
    let use_path = has_arg(args, 1) && crate::vm::ops::truthy(&arg(args, 1));
    let open_path = if use_path {
        vm.resolve_include_path(vm.caller_frame_idx(), &path)
            .map(|p| p.as_os_str().as_bytes().to_vec())
            .unwrap_or(path)
    } else {
        path
    };
    let Some(mut s) = crate::builtins::streams::open_read(vm, &open_path, "get_meta_tags", &None)
    else {
        return Zval::Bool(false);
    };
    let mut bytes = Vec::new();
    loop {
        match s.read_some(8192, vm) {
            Some(b) if b.is_empty() => break,
            Some(b) => bytes.extend_from_slice(&b),
            None => break,
        }
    }
    drop(s);

    let mut out = ZArray::new();
    let mut sc = MetaScanner {
        src: &bytes,
        pos: 0,
        eof: false,
        ulc: false,
        lc: 0,
        in_meta: false,
    };
    let mut in_tag = false;
    let mut done = false;
    let mut looking_for_val = false;
    let (mut have_name, mut have_content) = (false, false);
    let (mut saw_name, mut saw_content) = (false, false);
    let mut name: Option<Vec<u8>> = None;
    let mut value: Option<Vec<u8>> = None;
    let mut tok_last = MetaTok::Eof;

    while !done {
        let tok = sc.token();
        if tok == MetaTok::Eof {
            break;
        }
        match &tok {
            MetaTok::Id(t) => {
                if tok_last == MetaTok::OpenTag {
                    sc.in_meta = t.eq_ignore_ascii_case(b"meta");
                } else if tok_last == MetaTok::Slash && in_tag {
                    if t.eq_ignore_ascii_case(b"head") {
                        done = true;
                    }
                } else if tok_last == MetaTok::Equal && looking_for_val {
                    if saw_name {
                        name = Some(meta_name(t));
                        have_name = true;
                    } else if saw_content {
                        value = Some(t.clone());
                        have_content = true;
                    }
                    looking_for_val = false;
                } else if sc.in_meta {
                    if t.eq_ignore_ascii_case(b"name") {
                        saw_name = true;
                        saw_content = false;
                        looking_for_val = true;
                    } else if t.eq_ignore_ascii_case(b"content") {
                        saw_name = false;
                        saw_content = true;
                        looking_for_val = true;
                    }
                }
            }
            MetaTok::Str(t) => {
                if tok_last == MetaTok::Equal && looking_for_val {
                    if saw_name {
                        name = Some(meta_name(t));
                        have_name = true;
                    } else if saw_content {
                        value = Some(t.clone());
                        have_content = true;
                    }
                    looking_for_val = false;
                }
            }
            MetaTok::OpenTag => {
                if looking_for_val {
                    looking_for_val = false;
                    have_name = false;
                    saw_name = false;
                    have_content = false;
                    saw_content = false;
                }
                in_tag = true;
            }
            MetaTok::CloseTag => {
                if have_name {
                    let n = name.take().unwrap_or_default();
                    let v = if have_content {
                        let v = value.as_deref().unwrap_or_default();
                        // add_assoc_string stops at the first NUL
                        v[..v.iter().position(|&b| b == 0).unwrap_or(v.len())].to_vec()
                    } else {
                        Vec::new()
                    };
                    out.set(Key::from_bytes(&n), Zval::Str(ZStr::new(v)));
                }
                name = None;
                value = None;
                in_tag = false;
                looking_for_val = false;
                have_name = false;
                saw_name = false;
                have_content = false;
                saw_content = false;
                sc.in_meta = false;
            }
            _ => {}
        }
        tok_last = tok;
    }
    arr(out)
}

fn split_lines(bytes: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            out.push(&bytes[start..=i]);
            start = i + 1;
        }
    }
    if start < bytes.len() {
        out.push(&bytes[start..]);
    }
    out
}

fn strip_eol(line: &[u8]) -> Vec<u8> {
    let mut t = line;
    if t.ends_with(b"\n") {
        t = &t[..t.len() - 1];
    }
    if t.ends_with(b"\r") {
        t = &t[..t.len() - 1];
    }
    t.to_vec()
}

fn readfile(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let mut path = path_bytes(vm, &arg(args, 0));
    // Z_PARAM_PATH: a null byte is a ValueError
    if path.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Bool(false);
    }
    // the second argument enables the include_path search (file.c:1866)
    let use_include_path = has_arg(args, 1) && crate::vm::ops::truthy(&arg(args, 1));
    if let Some(archive_path) = super::phar::stream::intercepted_file(vm, &path, use_include_path) {
        path = archive_path;
    } else if use_include_path {
        path = vm
            .resolve_include_path(vm.caller_frame_idx(), &path)
            .map(|p| p.as_os_str().as_bytes().to_vec())
            .unwrap_or(path);
    }
    let ctx = super::context::resolve(vm, args, 2, false);
    let Some(mut s) = crate::builtins::streams::open_read(vm, &path, "readfile", &Some(ctx)) else {
        return Zval::Bool(false);
    };
    let mut total = 0i64;
    loop {
        match s.read_some(8192, vm) {
            Some(b) if b.is_empty() => break,
            Some(b) => {
                total += b.len() as i64;
                vm.output_write(&b);
            }
            // php_stream_passthru returns -1 only when nothing was read
            None => return Zval::Long(if total == 0 { -1 } else { total }),
        }
    }
    Zval::Long(total)
}

pub(crate) fn fpassthru(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let mut total = 0i64;
    while !crate::mem::overflow_pending() && vm.exception.is_none() {
        match s.read_exact_up_to(8192, vm) {
            Some(b) if b.is_empty() => break,
            Some(b) => {
                total += b.len() as i64;
                drop(s);
                vm.output_write(&b);
                s = match stream_of(vm, &v) {
                    Some(s) => s,
                    None => return Zval::Long(total),
                };
            }
            // streams.c:1592: a hard read error with nothing copied yet
            // returns -1, which fpassthru reports as int(-1)
            None => return Zval::Long(-1),
        }
    }
    Zval::Long(total)
}

// ---- Group C: stat family (filestat.c) ----

/// `php_statpage`'s cached result (pageinfo.c: BG(page_uid) and friends).
#[derive(Clone, Copy)]
pub struct PageStat {
    pub uid: i64,
    pub gid: i64,
    pub inode: i64,
    pub mtime: i64,
}

/// Cached `stat` result. Keyed by the path string PHP was given.
#[derive(Clone, Copy)]
pub struct StatBuf {
    pub(crate) dev: i64,
    pub(crate) ino: i64,
    pub(crate) mode: i64,
    pub(crate) nlink: i64,
    pub(crate) uid: i64,
    pub(crate) gid: i64,
    pub(crate) rdev: i64,
    pub(crate) size: i64,
    pub(crate) atime: i64,
    pub(crate) mtime: i64,
    pub(crate) ctime: i64,
    pub(crate) blksize: i64,
    pub(crate) blocks: i64,
}

#[cfg(not(target_os = "wasi"))]
fn stat_of(md: &std::fs::Metadata) -> StatBuf {
    StatBuf {
        dev: md.dev() as i64,
        ino: md.ino() as i64,
        mode: md.mode() as i64,
        nlink: md.nlink() as i64,
        uid: md.uid() as i64,
        gid: md.gid() as i64,
        rdev: md.rdev() as i64,
        size: md.size() as i64,
        atime: md.atime(),
        mtime: md.mtime(),
        ctime: md.ctime(),
        blksize: md.blksize() as i64,
        blocks: md.blocks() as i64,
    }
}

#[cfg(not(target_os = "wasi"))]
fn stat_local(path: &[u8], follow: bool) -> std::io::Result<StatBuf> {
    let metadata = if follow {
        std::fs::metadata(os_path(path))
    } else {
        std::fs::symlink_metadata(os_path(path))
    };
    metadata.map(|md| stat_of(&md))
}

#[cfg(not(target_os = "wasi"))]
fn stat_file(file: &std::fs::File) -> std::io::Result<StatBuf> {
    file.metadata().map(|md| stat_of(&md))
}

#[cfg(target_os = "wasi")]
fn stat_local(path: &[u8], follow: bool) -> std::io::Result<StatBuf> {
    let path = std::ffi::CString::new(path)?;
    let mut stat = std::mem::MaybeUninit::uninit();
    // The C library implements both operations through WASI preopens.
    let result = unsafe {
        if follow {
            libc::stat(path.as_ptr(), stat.as_mut_ptr())
        } else {
            libc::lstat(path.as_ptr(), stat.as_mut_ptr())
        }
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // A successful stat call initializes the output structure.
    Ok(stat_of(&unsafe { stat.assume_init() }))
}

#[cfg(target_os = "wasi")]
fn stat_file(file: &std::fs::File) -> std::io::Result<StatBuf> {
    use std::os::fd::AsRawFd;
    let mut stat = std::mem::MaybeUninit::uninit();
    if unsafe { libc::fstat(file.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // A successful fstat call initializes the output structure.
    Ok(stat_of(&unsafe { stat.assume_init() }))
}

#[cfg(target_os = "wasi")]
fn stat_of(stat: &libc::stat) -> StatBuf {
    StatBuf {
        dev: stat.st_dev as i64,
        ino: stat.st_ino as i64,
        mode: i64::from(stat.st_mode),
        nlink: stat.st_nlink as i64,
        uid: i64::from(stat.st_uid),
        gid: i64::from(stat.st_gid),
        rdev: stat.st_rdev as i64,
        size: stat.st_size,
        atime: stat.st_atim.tv_sec,
        mtime: stat.st_mtim.tv_sec,
        ctime: stat.st_ctim.tv_sec,
        blksize: i64::from(stat.st_blksize),
        blocks: stat.st_blocks,
    }
}

/// The last successful lstat and stat queries (BG(CurrentLStatFile) and
/// BG(CurrentStatFile)).
#[derive(Default)]
pub struct StatCache([Option<(Vec<u8>, StatBuf)>; 2]);

impl StatCache {
    pub fn clear(&mut self) {
        self.0 = [None, None];
    }

    fn store(&mut self, follow: bool, path: &[u8], stat: StatBuf) {
        let slot = &mut self.0[usize::from(follow)];
        if let Some((name, cached)) = slot {
            name.clear();
            name.extend_from_slice(path);
            *cached = stat;
        } else {
            *slot = Some((path.to_vec(), stat));
        }
    }
}

/// `PHP_STREAM_URL_STAT_*` (php_streams.h:452).
const URL_STAT_LINK: i64 = 1;
const URL_STAT_QUIET: i64 = 2;
const URL_STAT_IGNORE_OPEN_BASEDIR: i64 = 4;

/// filestat.c:php_stat — `flags` are the URL_STAT_* bits the operation passes
/// to the wrapper (LINK is lstat).
pub(crate) fn do_stat(vm: &mut Vm, path: &[u8], flags: i64) -> Option<StatBuf> {
    // an empty path is ENOENT, not the cwd (plain_wrapper.c:1274 stats it raw)
    if path.is_empty() {
        return None;
    }
    let follow = flags & URL_STAT_LINK == 0;
    let is_phar = path.len() >= 7 && path[..7].eq_ignore_ascii_case(b"phar://");
    // A mounted path uses the caller's current filesystem permissions.
    let cacheable = !is_phar || !vm.ext.phar.has_mounts();
    // filestat.c:1274: the cache is consulted before the wrapper runs;
    // php_stat keeps the stat and lstat results apart (BG(CurrentStatFile)
    // vs BG(CurrentLStatFile)), so look in its corresponding cache.
    let cache_index = usize::from(follow);
    if cacheable
        && let Some((cached_path, stat)) = &vm.ext.stat_cache.0[cache_index]
        && cached_path == path
    {
        return Some(*stat);
    }
    // the phar wrapper answers its own stat (phar_wrapper_stat)
    let stat = if path.len() >= 6
        && path[..6].eq_ignore_ascii_case(b"prx://")
        && let Some(bundle) = &vm.prx_bundle
    {
        bundle.stat_buf(path)?
    } else if is_phar {
        super::phar::stream::stat_buf(vm, path)?
    } else if crate::builtins::streams::path_scheme(path).is_some_and(|scheme| {
        scheme.eq_ignore_ascii_case(b"ftp") || scheme.eq_ignore_ascii_case(b"ftps")
    }) {
        #[cfg(not(target_os = "wasi"))]
        {
            super::ftp_wrapper::url_stat(vm, path, &None)?
        }
        #[cfg(target_os = "wasi")]
        {
            return None;
        }
    } else if let Some(class) = crate::builtins::streams::user_wrapper_class(vm, path) {
        let mut us = super::userstream::new_wrapper(vm, &class, &None)?;
        let fields = us.url_stat(vm, path, flags)?;
        fields_to_stat(&fields)
    } else {
        let full = absolute_path(&vm.cwd, path);
        if vm.fpm_fast_cache
            && follow
            && let Some(cached) = fast_stat_lookup(&full)
        {
            cached?
        } else {
            let res = stat_local(&full, follow).ok();
            if vm.fpm_fast_cache && follow {
                fast_stat_store(full.into_owned(), res);
            }
            res?
        }
    };
    if cacheable && !follow {
        vm.ext.stat_cache.store(false, path, stat);
    }
    // lstat on a non-link also supplies the follow result.
    if cacheable && (follow || stat.mode & 0o170000 != 0o120000) {
        vm.ext.stat_cache.store(true, path, stat);
    }
    Some(stat)
}

/// The flag set php_stat uses: `stat()`/`lstat()` pass IGNORE_OPEN_BASEDIR,
/// the existence and ability checks add QUIET.
const STAT_PLAIN: i64 = URL_STAT_IGNORE_OPEN_BASEDIR;
const STAT_CHECK: i64 = URL_STAT_QUIET | URL_STAT_IGNORE_OPEN_BASEDIR;
const STAT_CHECK_LINK: i64 = STAT_CHECK | URL_STAT_LINK;

/// The named fields of a wrapper's url_stat/stream_stat array, zero for the
/// ones it left out (userspace.c fills a zeroed statbuf).
fn fields_to_stat(fields: &[(String, i64)]) -> StatBuf {
    let get = |n: &str| {
        fields
            .iter()
            .find(|(k, _)| k == n)
            .map(|(_, v)| *v)
            .unwrap_or(0)
    };
    StatBuf {
        dev: get("dev"),
        ino: get("ino"),
        mode: get("mode"),
        nlink: get("nlink"),
        uid: get("uid"),
        gid: get("gid"),
        rdev: get("rdev"),
        size: get("size"),
        atime: get("atime"),
        mtime: get("mtime"),
        ctime: get("ctime"),
        blksize: get("blksize"),
        blocks: get("blocks"),
    }
}

impl StatBuf {
    /// filestat.c: the array is numeric 0..12 interleaved with the named keys,
    /// in the order PHP's `stat` macro emits them.
    pub(crate) fn to_array(self) -> ZArray {
        let mut a = ZArray::new();
        let pairs: &[(&str, i64)] = &[
            ("dev", self.dev),
            ("ino", self.ino),
            ("mode", self.mode),
            ("nlink", self.nlink),
            ("uid", self.uid),
            ("gid", self.gid),
            ("rdev", self.rdev),
            ("size", self.size),
            ("atime", self.atime),
            ("mtime", self.mtime),
            ("ctime", self.ctime),
            ("blksize", self.blksize),
            ("blocks", self.blocks),
        ];
        // numeric keys first: the packed array keeps them in front, and PHP's
        // stat array lists 0..12 before the names
        for (i, (_, val)) in pairs.iter().enumerate() {
            a.set(Key::Int(i as i64), Zval::Long(*val));
        }
        for (name, val) in pairs {
            a.set(Key::from_bytes(name.as_bytes()), Zval::Long(*val));
        }
        a
    }
}

fn stat_for_builtin(vm: &mut Vm, path: &[u8], flags: i64) -> Result<Option<StatBuf>, ()> {
    if let Some(stat) = super::phar::stream::intercepted_stat(vm, path, false) {
        return Ok(stat.map(|(stat, _)| stat));
    }
    if check_open_basedir(vm, path) {
        return Err(());
    }
    Ok(do_stat(vm, path, flags))
}

fn stat_fn(name: &str, flags: i64) -> impl Fn(&mut Vm, &mut CallArgs) -> Zval {
    move |vm, args| {
        let path = path_bytes(vm, &arg(args, 0));
        if bad_stat_path(vm, name, &path) {
            return Zval::Bool(false);
        }
        let Ok(stat) = stat_for_builtin(vm, &path, flags) else {
            return Zval::Bool(false);
        };
        match stat {
            Some(b) => arr(b.to_array()),
            None => {
                // filestat.c:842: link operations say "Lstat failed for"
                let l = if flags & URL_STAT_LINK != 0 { "L" } else { "" };
                vm.warn(format!(
                    "{name}(): {l}stat failed for {}",
                    String::from_utf8_lossy(&path)
                ));
                Zval::Bool(false)
            }
        }
    }
}

fn stat(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    stat_fn("stat", STAT_PLAIN)(vm, args)
}
fn lstat(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    stat_fn("lstat", STAT_PLAIN | URL_STAT_LINK)(vm, args)
}

/// `php_zip_ops_stat` (zip_stream.c) through the stream's orig_path.
#[cfg(feature = "ext-zip")]
fn zip_ops_stat(s: &Stream) -> Option<super::zip::ZipStat> {
    #[cfg(feature = "ext-zip")]
    if let StreamData::Zip(z) = &s.data {
        return z.stat(s.path.as_bytes());
    }
    None
}

/// `php_stream_stat` for the ops that implement it: the plain file wrapper and
/// memory.c's synthetic stat (TEMP forwards to its inner stream).
pub(crate) fn stream_stat(s: &Stream) -> Option<StatBuf> {
    #[cfg(not(target_os = "wasi"))]
    if let Some(file) = s.data.standard_file() {
        return file.and_then(|file| stat_file(&file)).ok();
    }
    match &s.data {
        StreamData::File(f) => stat_file(f).ok(),
        #[cfg(all(unix, feature = "ext-ev"))]
        StreamData::EvFd { fd, .. } => ev_descriptor_stat(fd),
        StreamData::Memory { buf, spill, .. } => match spill {
            Some(f) => stat_file(f).ok(),
            None => Some(StatBuf {
                dev: 0xC,
                ino: 0,
                mode: if s.mode.as_bytes() == b"rb" {
                    0o444
                } else {
                    0o666
                } | 0o100000,
                nlink: 1,
                uid: 0,
                gid: 0,
                rdev: -1,
                size: buf.len() as i64,
                atime: 0,
                mtime: 0,
                ctime: 0,
                blksize: -1,
                blocks: -1,
            }),
        },
        // php_zip_ops_stat (zip_stream.c): re-open the archive from
        // stream->orig_path and stat the entry after the '#'
        #[cfg(feature = "ext-zip")]
        StreamData::Zip(_) => {
            let b = zip_ops_stat(s)?;
            Some(StatBuf {
                dev: 0,
                ino: -1,
                mode: if b.is_dir { 0o40000 } else { 0o100000 },
                nlink: 1,
                uid: 0,
                gid: 0,
                rdev: -1,
                size: if b.is_dir { 0 } else { b.size as i64 },
                atime: b.mtime,
                mtime: b.mtime,
                ctime: b.mtime,
                blksize: -1,
                blocks: -1,
            })
        }
        // phar_stream_stat (stream.c:535): phar_dostat's fields
        StreamData::Phar(p) => {
            let ar = p.archive.borrow();
            let (mode, size, mtime, ino) = {
                let e = ar.find(&p.name)?;
                let mut mode = (e.flags & super::phar::PHAR_ENT_PERM_MASK) as i64;
                mode |= if e.is_dir { 0o040000 } else { 0o100000 };
                if !ar.is_writeable {
                    mode = (mode & 0o555) | (mode & !0o777);
                }
                (
                    mode,
                    if e.is_dir {
                        0
                    } else {
                        e.uncompressed_filesize as i64
                    },
                    e.timestamp as i64,
                    e.inode as i64,
                )
            };
            Some(StatBuf {
                dev: 0xc,
                ino,
                mode,
                nlink: 1,
                uid: 0,
                gid: 0,
                rdev: -1,
                size,
                atime: mtime,
                mtime,
                ctime: mtime,
                blksize: -1,
                blocks: -1,
            })
        }
        _ => None,
    }
}

fn fstat(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    // the "dir" ops have no ->stat (plain_wrapper.c:1104)
    if is_dir_stream(&v) && !is_user_dir(&v) {
        return Zval::Bool(false);
    }
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    match stat_open_stream(vm, &mut s) {
        Some(stat) => arr(stat.to_array()),
        None => Zval::Bool(false),
    }
}

#[cfg(all(unix, feature = "ext-ev"))]
fn ev_descriptor_stat(fd: &super::ev::fd::WatcherFd) -> Option<StatBuf> {
    fd.file().and_then(|file| stat_file(&file)).ok()
}

pub(crate) fn stat_open_stream(vm: &mut Vm, s: &mut Stream) -> Option<StatBuf> {
    // A user wrapper supplies the stat fields through stream_stat.
    match &mut s.data {
        StreamData::User(stream) => stream.stat(vm).map(|fields| fields_to_stat(&fields)),
        _ => stream_stat(s),
    }
}

/// filestat.c:820: a plain-wrapper stat with an empty filename is a silent
/// false, and a NUL byte warns before the stat is even attempted.
fn bad_stat_path(vm: &mut Vm, name: &str, path: &[u8]) -> bool {
    if path.is_empty() {
        return true;
    }
    if path.contains(&0) {
        vm.warn(format!("{name}(): Filename contains null byte"));
        return true;
    }
    false
}

fn stat_field(vm: &mut Vm, args: &mut CallArgs, name: &str, pick: fn(&StatBuf) -> i64) -> Zval {
    let path = stat_path(vm, args);
    if bad_stat_path(vm, name, &path) {
        return Zval::Bool(false);
    }
    let Ok(stat) = stat_for_builtin(vm, &path, STAT_PLAIN) else {
        return Zval::Bool(false);
    };
    match stat {
        Some(b) => Zval::Long(pick(&b)),
        None => {
            vm.warn(format!(
                "{name}(): stat failed for {}",
                String::from_utf8_lossy(&path)
            ));
            Zval::Bool(false)
        }
    }
}

fn filesize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    stat_field(vm, args, "filesize", |b| b.size)
}
fn filemtime(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    stat_field(vm, args, "filemtime", |b| b.mtime)
}
fn fileatime(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    stat_field(vm, args, "fileatime", |b| b.atime)
}
fn filectime(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    stat_field(vm, args, "filectime", |b| b.ctime)
}
fn fileowner(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    stat_field(vm, args, "fileowner", |b| b.uid)
}
fn filegroup(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    stat_field(vm, args, "filegroup", |b| b.gid)
}
fn fileperms(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    stat_field(vm, args, "fileperms", |b| b.mode)
}
fn fileinode(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    stat_field(vm, args, "fileinode", |b| b.ino)
}

enum StatPath {
    Argument(Argument),
    Converted(Vec<u8>),
}

impl std::ops::Deref for StatPath {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Self::Argument(value) => match &**value {
                Zval::Str(path) => path.as_bytes(),
                _ => unreachable!("a direct stat path is a string"),
            },
            Self::Converted(bytes) => bytes,
        }
    }
}

impl AsRef<[u8]> for StatPath {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

fn stat_path(vm: &Vm, args: &CallArgs) -> StatPath {
    if let Some(value) = args.first()
        && matches!(&*value, Zval::Str(_))
    {
        return StatPath::Argument(value);
    }
    StatPath::Converted(path_bytes(vm, &arg(args, 0)))
}

fn file_exists(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let path = stat_path(vm, args);
    // filestat.c:764: empty and NUL-byte paths never exist
    if path.is_empty() || path.contains(&0) {
        return Zval::Bool(false);
    }
    // filestat.c:764: the existence checks resolve an unclaimed scheme://
    // through the plain wrapper's cwd expansion
    if is_stream_path(&path) && !wrapper_known(vm, &path) {
        warn_unknown_wrapper(vm, "file_exists", &path);
        let full = unknown_wrapper_path(vm, &path);
        let c = cstring(&full);
        return Zval::Bool(unsafe { libc::access(c.as_ptr(), libc::F_OK) } == 0);
    }
    if let Some(stat) = super::phar::stream::intercepted_stat(vm, &path, false) {
        return Zval::Bool(stat.is_some());
    }
    // filestat.c:764: a plain file's FS_EXISTS is access(F_OK) and returns
    // before the stat cache. A path removed after an earlier stat() is gone.
    if !is_stream_path(&path) {
        return Zval::Bool(able_check(vm, &path, libc::F_OK));
    }
    Zval::Bool(
        stat_for_builtin(vm, &path, STAT_CHECK)
            .ok()
            .flatten()
            .is_some(),
    )
}

const S_IFMT: i64 = 0o170000;
const S_IFREG: i64 = 0o100000;
const S_IFDIR: i64 = 0o040000;
const S_IFLNK: i64 = 0o120000;

fn is_file(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let path = stat_path(vm, args);
    if let Some(stat) = super::phar::stream::intercepted_stat(vm, &path, true) {
        return Zval::Bool(stat.is_some_and(|(stat, _)| stat.mode & S_IFDIR == 0));
    }
    if check_open_basedir(vm, &path) {
        return Zval::Bool(false);
    }
    Zval::Bool(do_stat(vm, &path, STAT_CHECK).is_some_and(|b| b.mode & S_IFMT == S_IFREG))
}
fn is_dir(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let path = stat_path(vm, args);
    Zval::Bool(
        stat_for_builtin(vm, &path, STAT_CHECK)
            .ok()
            .flatten()
            .is_some_and(|b| b.mode & S_IFMT == S_IFDIR),
    )
}
fn is_link(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let path = stat_path(vm, args);
    if let Some(stat) = super::phar::stream::intercepted_stat(vm, &path, true) {
        return Zval::Bool(stat.is_some_and(|(stat, _)| stat.mode & S_IFLNK == S_IFLNK));
    }
    if check_open_basedir(vm, &path) {
        return Zval::Bool(false);
    }
    // is_link uses lstat (filestat.c)
    Zval::Bool(do_stat(vm, &path, STAT_CHECK_LINK).is_some_and(|b| b.mode & S_IFMT == S_IFLNK))
}
/// The FS_IS_R/W/X checks (filestat.c:751): a plain file goes to access(2),
/// any other wrapper is stat'ed and the mode bits decide.
pub(crate) fn able_check(vm: &mut Vm, path: &[u8], which: i32) -> bool {
    // `php_stat`: an access check runs open_basedir before any wrapper
    // (filestat.c:759)
    if check_open_basedir(vm, path) {
        return false;
    }
    // the phar wrapper answers url_stat, so its mode bits decide
    let phar = path.len() >= 7 && path[..7].eq_ignore_ascii_case(b"phar://");
    if !phar && crate::builtins::streams::user_wrapper_class(vm, path).is_none() {
        let full = abs_path(vm, path);
        if vm.fpm_fast_cache
            && (which == libc::F_OK || which == libc::R_OK)
            && let Some(cached) = fast_stat_lookup(&full)
        {
            return match cached {
                Some(b) => which == libc::F_OK || stat_allows(&b, which),
                None => false,
            };
        }
        let c = cstring(&full);
        let ok = unsafe { libc::access(c.as_ptr(), which) } == 0;
        if vm.fpm_fast_cache && which == libc::F_OK {
            let st = if ok {
                stat_local(&full, true).ok()
            } else {
                None
            };
            fast_stat_store(full, st);
        }
        return ok;
    }
    let Some(b) = do_stat(vm, path, STAT_CHECK) else {
        return false;
    };
    stat_allows(&b, which)
}

fn stat_allows(b: &StatBuf, which: i32) -> bool {
    let mask = if b.uid as u32 == crate::platform::uid() {
        match which {
            libc::R_OK => 0o400,
            libc::W_OK => 0o200,
            _ => 0o100,
        }
    } else if b.gid as u32 == crate::platform::gid() {
        match which {
            libc::R_OK => 0o040,
            libc::W_OK => 0o020,
            _ => 0o010,
        }
    } else {
        match which {
            libc::R_OK => 0o004,
            libc::W_OK => 0o002,
            _ => 0o001,
        }
    };
    b.mode & mask != 0
}

/// filestat.c:764: an empty or NUL-byte path is never accessible, silently
/// (the R/W/X types are existence checks, so the NUL warning is skipped).
fn able(vm: &mut Vm, args: &mut CallArgs, which: i32, intercept: bool) -> Zval {
    let path = stat_path(vm, args);
    if path.is_empty() || path.contains(&0) {
        return Zval::Bool(false);
    }
    if intercept && let Some(stat) = super::phar::stream::intercepted_stat(vm, &path, false) {
        return Zval::Bool(stat.is_some_and(|(stat, virtual_dir)| {
            virtual_dir
                || ((which != libc::X_OK || stat.mode & S_IFDIR == 0) && stat_allows(&stat, which))
        }));
    }
    Zval::Bool(able_check(vm, &path, which))
}
fn is_readable(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    able(vm, args, libc::R_OK, true)
}
fn is_writable(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    able(vm, args, libc::W_OK, true)
}
fn is_writeable(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // Phar replaces the is_writable handler, leaving this alias alone.
    able(vm, args, libc::W_OK, false)
}
fn is_executable(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    able(vm, args, libc::X_OK, true)
}

fn cstring(b: &[u8]) -> std::ffi::CString {
    std::ffi::CString::new(b.to_vec()).unwrap_or_else(|_| std::ffi::CString::new("").unwrap())
}

fn filetype(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let path = stat_path(vm, args);
    if bad_stat_path(vm, "filetype", &path) {
        return Zval::Bool(false);
    }
    let Ok(stat) = stat_for_builtin(vm, &path, STAT_PLAIN | URL_STAT_LINK) else {
        return Zval::Bool(false);
    };
    match stat {
        Some(b) => {
            let t = match b.mode & S_IFMT {
                S_IFREG => "file",
                S_IFDIR => "dir",
                0o120000 => "link",
                0o020000 => "char",
                0o060000 => "block",
                0o010000 => "fifo",
                0o140000 => "socket",
                _ => "unknown",
            };
            Zval::from(t)
        }
        None => {
            vm.warn(format!(
                "filetype(): Lstat failed for {}",
                String::from_utf8_lossy(&path)
            ));
            Zval::Bool(false)
        }
    }
}

fn clearstatcache(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    // An omitted path reaches PHP as NULL and clears the entire cache
    // (`filestat.c:697` clears `CurrentStatFile` unconditionally).
    // filestat.c:727: $clear_realpath_cache decides whether the realpath
    // buckets go too; the first argument defaults to false
    let clear_realpath = has_arg(args, 0) && crate::vm::ops::truthy(&arg(args, 0));
    let path = arg(args, 1);
    vm.ext.stat_cache.clear();
    FAST_STAT_CACHE.with(|c| c.borrow_mut().1.clear());
    if clear_realpath {
        clear_fast_realpath_cache();
        if has_arg(args, 1) && !path.is_null() && !matches!(&path, Zval::Str(st) if st.is_empty()) {
            let path = path_bytes(vm, &path);
            // realpath_cache_del: only that one bucket
            vm.realpath_cache.remove(&path);
        } else {
            vm.realpath_cache.clear();
        }
    }
    Zval::Null
}

// ---- Group D: filesystem mutation ----

/// A metadata op on a registered user wrapper (userspace.c:1066-1266). None
/// means the path is not a user-wrapper URL.
fn user_meta(vm: &mut Vm, path: &[u8], method: &str, args: Vec<Zval>) -> Option<bool> {
    let class = crate::builtins::streams::user_wrapper_class(vm, path)?;
    Some(match super::userstream::new_wrapper(vm, &class, &None) {
        Some(mut us) => us.meta(vm, method, args),
        None => false,
    })
}

fn mkdir(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let path = path_bytes(vm, &arg(args, 0));
    if path.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Bool(false);
    }
    let recursive = has_arg(args, 2) && crate::vm::ops::truthy(&arg(args, 2));
    if path.is_empty() || path.eq_ignore_ascii_case(b"file://") {
        let reason = if recursive {
            "Invalid path"
        } else {
            "No such file or directory"
        };
        vm.warn(format!("mkdir(): {reason}"));
        return Zval::Bool(false);
    }
    if check_open_basedir(vm, &path) {
        return Zval::Bool(false);
    }
    if vm.sandbox.is_some() && !crate::sandbox::check_fs(vm, &path, true) {
        return Zval::Bool(false);
    }
    let mode = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1)) as u32
    } else {
        0o777
    };
    // streams.c:2142: a wrapper without stream_mkdir just returns 0
    if is_zlib_wrapper(&path) {
        return Zval::Bool(false);
    }
    if path.len() >= 7 && path[..7].eq_ignore_ascii_case(b"phar://") {
        return match super::phar::stream::mkdir(vm, &path) {
            Ok(()) => Zval::Bool(true),
            Err(msg) => {
                vm.warn(format!("mkdir(): {msg}"));
                Zval::Bool(false)
            }
        };
    }
    let options = (recursive as i64) | 8; // PHP_STREAM_MKDIR_RECURSIVE | REPORT_ERRORS
    if let Some(ok) = user_meta(
        vm,
        &path,
        "mkdir",
        vec![
            Zval::Str(ZStr::new(path.clone())),
            Zval::Long(mode as i64),
            Zval::Long(options),
        ],
    ) {
        return Zval::Bool(ok);
    }
    // the ftp wrapper's stream_mkdir (ftp_fopen_wrapper.c:1056)
    #[cfg(not(target_os = "wasi"))]
    if let Some(scheme) = crate::builtins::streams::path_scheme(&path)
        && (scheme.eq_ignore_ascii_case(b"ftp") || scheme.eq_ignore_ascii_case(b"ftps"))
    {
        let ctx = Some(super::context::resolve(vm, args, 3, false));
        return Zval::Bool(super::ftp_wrapper::mkdir(vm, &path, recursive, &ctx));
    }
    let full = abs_path(vm, &path);
    let shown = String::from_utf8_lossy(&path);
    // umask applies to the created directory (php mkdir -> mkdir(2))
    #[cfg(not(target_os = "wasi"))]
    let eff = mode & !vm.ext.umask;
    let res = if recursive {
        std::fs::create_dir_all(os_path(&full))
    } else {
        std::fs::create_dir(os_path(&full))
    };
    match res {
        Ok(()) => {
            #[cfg(not(target_os = "wasi"))]
            let _ = std::fs::set_permissions(os_path(&full), std::fs::Permissions::from_mode(eff));
            // plain_wrapper.c:1653 clears the stat cache only: mkdir does not
            // drop realpath buckets (unlike unlink/rename/rmdir)
            vm.ext.stat_cache.clear();
            FAST_STAT_CACHE.with(|c| c.borrow_mut().1.clear());
            Zval::Bool(true)
        }
        Err(e) => {
            let text = e.raw_os_error().map(os_error_text).unwrap_or(e.to_string());
            vm.warn(format!("mkdir(): {text}"));
            let _ = shown;
            Zval::Bool(false)
        }
    }
}

fn rmdir(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let path = path_bytes(vm, &arg(args, 0));
    if path.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Bool(false);
    }
    if check_open_basedir(vm, &path) {
        return Zval::Bool(false);
    }
    if vm.sandbox.is_some() && !crate::sandbox::check_fs(vm, &path, true) {
        return Zval::Bool(false);
    }
    // streams.c:2156: same silent 0 for a missing stream_rmdir
    if is_zlib_wrapper(&path) {
        return Zval::Bool(false);
    }
    if path.len() >= 7 && path[..7].eq_ignore_ascii_case(b"phar://") {
        return match super::phar::stream::rmdir(vm, &path) {
            Ok(()) => Zval::Bool(true),
            Err(msg) => {
                vm.warn(format!("rmdir(): {msg}"));
                Zval::Bool(false)
            }
        };
    }
    if let Some(ok) = user_meta(
        vm,
        &path,
        "rmdir",
        vec![Zval::Str(ZStr::new(path.clone())), Zval::Long(8)],
    ) {
        return Zval::Bool(ok);
    }
    match std::fs::remove_dir(os_path(&abs_path(vm, &path))) {
        Ok(()) => {
            // plain_wrapper.c:1560 clears both caches after rmdir
            vm.ext.stat_cache.clear();
            clear_fast_realpath_cache();
            vm.realpath_cache.clear();
            Zval::Bool(true)
        }
        Err(e) => {
            let text = e.raw_os_error().map(os_error_text).unwrap_or(e.to_string());
            vm.warn(format!(
                "rmdir({}): {}",
                String::from_utf8_lossy(&path),
                text
            ));
            Zval::Bool(false)
        }
    }
}

fn unlink(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let path = path_bytes(vm, &arg(args, 0));
    // an empty path reaches unlink(2) as "" and fails ENOENT, not as the cwd
    if path.is_empty() {
        vm.warn("unlink(): No such file or directory");
        return Zval::Bool(false);
    }
    if check_open_basedir(vm, &path) {
        return Zval::Bool(false);
    }
    if vm.sandbox.is_some() && !crate::sandbox::check_fs(vm, &path, true) {
        return Zval::Bool(false);
    }
    // file.c:1259: no wops->unlink
    if is_zlib_wrapper(&path) {
        vm.warn("unlink(): ZLIB does not allow unlinking");
        return Zval::Bool(false);
    }
    if let Some(ok) = user_meta(
        vm,
        &path,
        "unlink",
        vec![Zval::Str(ZStr::new(path.clone()))],
    ) {
        return Zval::Bool(ok);
    }
    // the phar wrapper's unlink removes the entry and rewrites the archive
    if path.len() >= 7 && path[..7].eq_ignore_ascii_case(b"phar://") {
        return match super::phar::stream::unlink(vm, &path) {
            Ok(()) => {
                vm.ext.stat_cache.clear();
                FAST_STAT_CACHE.with(|c| c.borrow_mut().1.clear());
                Zval::Bool(true)
            }
            Err(messages) => {
                for msg in messages {
                    vm.warn(format!("unlink(): {msg}"));
                }
                Zval::Bool(false)
            }
        };
    }
    match std::fs::remove_file(os_path(&abs_path(vm, &path))) {
        Ok(()) => {
            // plain_wrapper.c:1320 clears the stat and realpath caches
            vm.ext.stat_cache.clear();
            clear_fast_realpath_cache();
            vm.realpath_cache.clear();
            Zval::Bool(true)
        }
        Err(e) => {
            let text = e.raw_os_error().map(os_error_text).unwrap_or(e.to_string());
            vm.warn(format!(
                "unlink({}): {}",
                String::from_utf8_lossy(&path),
                text
            ));
            Zval::Bool(false)
        }
    }
}

fn rename_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let from = path_bytes(vm, &arg(args, 0));
    let to = path_bytes(vm, &arg(args, 1));
    // Z_PARAM_PATH rejects null bytes in either name (file.c:1204)
    if from.contains(&0) || to.contains(&0) {
        vm.arg_value_error(
            if from.contains(&0) { 1 } else { 2 },
            "must not contain any null bytes",
        );
        return Zval::Bool(false);
    }
    let is_phar = |path: &[u8]| {
        path.get(..7)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"phar://"))
    };
    let phar_registered = vm.ext.wrappers.iter().any(|w| w.as_bytes() == b"phar");
    let (from_phar, to_phar) = (
        phar_registered && is_phar(&from),
        phar_registered && is_phar(&to),
    );
    if !from_phar && !to_phar && (check_open_basedir(vm, &from) || check_open_basedir(vm, &to)) {
        return Zval::Bool(false);
    }
    // an empty name reaches rename(2) as "" and fails ENOENT
    if from.is_empty() || to.is_empty() {
        vm.warn(format!(
            "rename({},{}): No such file or directory",
            String::from_utf8_lossy(&from),
            String::from_utf8_lossy(&to)
        ));
        return Zval::Bool(false);
    }
    // file.c:1218: no wops->rename
    if is_zlib_wrapper(&from) {
        vm.warn("rename(): ZLIB wrapper does not support renaming");
        return Zval::Bool(false);
    }
    // file.c:1223: both names must resolve to the same wrapper. None is the
    // plain-files wrapper; an unknown scheme is not compared.
    let (fc, tc) = (
        crate::builtins::streams::user_wrapper_class(vm, &from),
        crate::builtins::streams::user_wrapper_class(vm, &to),
    );
    if (fc != tc && (fc.is_some() || tc.is_some())) || from_phar != to_phar {
        vm.warn("rename(): Cannot rename a file across wrapper types");
        return Zval::Bool(false);
    }
    if let Some(ok) = user_meta(
        vm,
        &from,
        "rename",
        vec![
            Zval::Str(ZStr::new(from.clone())),
            Zval::Str(ZStr::new(to.clone())),
        ],
    ) {
        return Zval::Bool(ok);
    }
    if from_phar {
        return match super::phar::stream::rename(vm, &from, &to) {
            Ok(()) => {
                vm.ext.stat_cache.clear();
                FAST_STAT_CACHE.with(|c| c.borrow_mut().1.clear());
                Zval::Bool(true)
            }
            Err(error) => {
                if vm.exception.is_none() {
                    vm.warn(format!("rename(): {error}"));
                }
                Zval::Bool(false)
            }
        };
    }
    match std::fs::rename(os_path(&abs_path(vm, &from)), os_path(&abs_path(vm, &to))) {
        Ok(()) => {
            // plain_wrapper.c:1428 clears the stat and realpath caches
            vm.ext.stat_cache.clear();
            clear_fast_realpath_cache();
            vm.realpath_cache.clear();
            Zval::Bool(true)
        }
        Err(e) => {
            let text = e.raw_os_error().map(os_error_text).unwrap_or(e.to_string());
            vm.warn(format!(
                "rename({},{}): {}",
                String::from_utf8_lossy(&from),
                String::from_utf8_lossy(&to),
                text
            ));
            Zval::Bool(false)
        }
    }
}

/// `copy()` (file.c:1407): `php_copy_file_ctx` stats both ends, then copies
/// stream to stream, so a data:// or user-wrapper source works.
fn copy_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let from = path_bytes(vm, &arg(args, 0));
    let to = path_bytes(vm, &arg(args, 1));
    let ctx = super::context::resolve(vm, args, 2, false);
    // file.c:1433 checks a plain-files source before the stat and copy
    let plain = super::streams::path_scheme(&from).is_none_or(|s| s.eq_ignore_ascii_case(b"file"));
    if plain && check_open_basedir(vm, &from) {
        return Zval::Bool(false);
    }
    // file.c:1433 locates the source before the copy, so an unknown scheme
    // warns once here as well as on each stat and open
    warn_unknown_wrapper(vm, "copy", &from);
    let mut stats = Vec::new();
    for (path, which) in [(&from, "first"), (&to, "second")] {
        // `php_stream_stat_path_ex` returning -1 (an open_basedir rejection is
        // the only case that reports it) ends the copy before any stream opens;
        // a path that merely does not exist is stat_result == 1, which PHP
        // treats as FAILURE as well, so both fall through here
        let Some(b) = stat_path_quiet(vm, "copy", path, &Some(ctx.clone())) else {
            // The QUIET stat reports nothing of its own. PHP's copy() ends
            // here (file.c:1450), but the caller still sees the stream error
            // the failed open would have produced.
            let plain_path = !path.starts_with(b"data:")
                && super::streams::path_scheme(path)
                    .is_none_or(|s| s.eq_ignore_ascii_case(b"file"));
            if plain_path && open_basedir_violation(vm, path).is_some() {
                let fname = vm.current_function_name();
                check_open_basedir(vm, path);
                vm.warn(format!(
                    "{fname}({}): Failed to open stream: Operation not permitted",
                    String::from_utf8_lossy(path)
                ));
                return Zval::Bool(false);
            }
            continue;
        };
        if b.mode & libc::S_IFMT as i64 == libc::S_IFDIR as i64 {
            vm.warn(format!(
                "copy(): The {which} argument to copy() function cannot be a directory"
            ));
            return Zval::Bool(false);
        }
        stats.push(b);
    }
    // the same file is not copied onto itself (file.c:1480)
    if let [a, b] = stats[..]
        && a.ino != 0
        && b.ino != 0
        && a.ino == b.ino
        && a.dev == b.dev
    {
        return Zval::Bool(false);
    }
    // Some WASI hosts report no inode identity. Resolve both plain paths
    // before opening the destination so aliases still cannot truncate input.
    #[cfg(target_os = "wasi")]
    if let [a, b] = stats[..]
        && (a.ino == 0 || b.ino == 0)
        && plain
        && super::streams::path_scheme(&to).is_none_or(|s| s.eq_ignore_ascii_case(b"file"))
        && super::streams::user_wrapper_class(vm, &from).is_none()
        && super::streams::user_wrapper_class(vm, &to).is_none()
        && std::fs::canonicalize(os_path(&abs_path(vm, &from)))
            .ok()
            .zip(std::fs::canonicalize(os_path(&abs_path(vm, &to))).ok())
            .is_some_and(|(from, to)| from == to)
    {
        return Zval::Bool(false);
    }
    let Some(mut src) = crate::builtins::streams::open_read(vm, &from, "copy", &Some(ctx.clone()))
    else {
        return Zval::Bool(false);
    };
    let Some(mut dst) = crate::builtins::streams::open_write(vm, &to, b"wb", "copy", &Some(ctx))
    else {
        return Zval::Bool(false);
    };
    let succeeded = loop {
        match src.read_exact_up_to(8192, vm) {
            Some(b) if b.is_empty() => break true,
            Some(b) => {
                if dst.write(&b, vm).is_none() {
                    break false;
                }
            }
            None => break false,
        }
    };
    crate::builtins::streams::close_owned_stream(vm, dst);
    Zval::Bool(succeeded)
}

/// `php_stream_locate_url_wrapper`'s warning for a scheme no wrapper claims
/// (streams.c:2043); the caller then falls back to the plain-files wrapper.
pub(crate) fn warn_unknown_wrapper(vm: &mut Vm, fname: &str, path: &[u8]) {
    if wrapper_known(vm, path) {
        return;
    }
    let lower = path.to_ascii_lowercase();
    let Some(i) = lower.windows(3).position(|w| w == b"://") else {
        return;
    };
    vm.warn(format!(
        "{fname}(): Unable to find the wrapper \"{}\" - did you forget to enable it when you configured PHP?",
        String::from_utf8_lossy(&lower[..i])
    ));
}

/// Whether a scheme names a built-in or registered wrapper: the exact scheme,
/// then its lowercase (streams.c:2035).
pub(crate) fn wrapper_known(vm: &Vm, path: &[u8]) -> bool {
    let Some(scheme) = crate::builtins::streams::path_scheme(path) else {
        return true;
    };
    let lower = scheme.to_ascii_lowercase();
    let has = |s: &[u8]| {
        vm.ext.wrappers.iter().any(|w| w.as_bytes() == s)
            || vm
                .ext
                .user_wrappers
                .iter()
                .any(|(p, _, _)| p.as_bytes() == s)
    };
    has(scheme) || has(&lower)
}

/// The `compress.zlib://` wrapper's wops label: it has no url_stat, unlink,
/// rename, mkdir, rmdir or dir_opener, which is what each caller reports.
pub(crate) fn is_zlib_wrapper(path: &[u8]) -> bool {
    path.len() >= 16 && path[..16].eq_ignore_ascii_case(b"compress.zlib://")
}

/// `php_is_stream_path` (php_streams.h:672): `scheme://`, which the plain
/// wrapper then expands against the cwd like any other path (bug76857).
pub(crate) fn is_stream_path(path: &[u8]) -> bool {
    let n = path
        .iter()
        .position(|&b| !(b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')))
        .unwrap_or(path.len());
    n > 0 && path[n..].starts_with(b"://")
}

/// The path the plain-files wrapper acts on for a URL no wrapper claimed:
/// `path_for_open` keeps the whole URL (streams.c:2046), and both `php_stat`
/// (filestat.c:768) and `_php_stream_fopen` (plain_wrapper.c:1168) then expand
/// it against the cwd, so `..` can climb out of it (bug76857).
pub(crate) fn unknown_wrapper_path(vm: &Vm, path: &[u8]) -> Vec<u8> {
    if !is_stream_path(path) {
        return abs_path(vm, path);
    }
    expand_filepath(vm, path, None).unwrap_or_else(|| abs_path(vm, path))
}

/// `php_stream_stat_path_ex(path, STREAM_URL_STAT_QUIET, ...)`: the plain
/// files stat, or a user wrapper's `url_stat`. It must not fill the `stat()`
/// cache, which only `php_stat` does. ext/libxml calls it before an open.
pub(crate) fn stat_path_quiet(
    vm: &mut Vm,
    fname: &str,
    path: &[u8],
    ctx: &Option<Zval>,
) -> Option<StatBuf> {
    if let Some(class) = crate::builtins::streams::user_wrapper_class(vm, path) {
        let mut us = super::userstream::new_wrapper(vm, &class, ctx)?;
        let fields = us.url_stat(vm, path, 2)?;
        return Some(fields_to_stat(&fields));
    }
    // streams.c:2088: locate warns for an unknown scheme even for a QUIET stat
    warn_unknown_wrapper(vm, fname, path);
    // `php_plain_files_url_stater`: a `file://` prefix is stripped, then
    // open_basedir is checked silently. Every other wrapper here has no
    // url_stat (`_php_stream_stat_path` reports -1), so neither open_basedir
    // nor the filesystem applies: a data:// URL can be far longer than a path.
    let bare = if path.len() >= 7 && path[..7].eq_ignore_ascii_case(b"file://") {
        &path[7..]
    } else {
        path
    };
    if super::streams::path_scheme(bare).is_some()
        || bare.starts_with(b"data:")
        || check_open_basedir_ex(vm, bare, false)
    {
        return None;
    }
    stat_local(&abs_path(vm, bare), true).ok()
}

/// filestat.c:575: a non-plain wrapper's `stream_metadata` call, or None when
/// the path belongs to the plain-files wrapper. `option` is PHP_STREAM_META_*.
fn meta_path(vm: &mut Vm, path: &[u8], option: i64, value: Zval) -> Option<bool> {
    let class = crate::builtins::streams::user_wrapper_class(vm, path)?;
    let args = vec![
        Zval::Str(ZStr::new(path.to_vec())),
        Zval::Long(option),
        value,
    ];
    Some(match super::userstream::new_wrapper(vm, &class, &None) {
        Some(mut us) => us.meta(vm, "stream_metadata", args),
        None => false,
    })
}

fn chmod(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let path = path_bytes(vm, &arg(args, 0));
    let mode = crate::vm::ops::to_long(&arg(args, 1)) as u32;
    // filestat.c:181: the plain-files wrapper checks open_basedir first
    if check_open_basedir(vm, &path) {
        return Zval::Bool(false);
    }
    if let Some(ok) = meta_path(vm, &path, 6, Zval::Long(mode as i64)) {
        return Zval::Bool(ok);
    }
    let full = abs_path(vm, &path);
    let c = cstring(&full);
    if unsafe { libc::chmod(c.as_ptr(), mode as libc::mode_t) } == 0 {
        vm.ext.stat_cache.clear();
        FAST_STAT_CACHE.with(|c| c.borrow_mut().1.clear());
        Zval::Bool(true)
    } else {
        let err = std::io::Error::last_os_error();
        vm.warn(format!(
            "chmod(): {}",
            os_error_text(err.raw_os_error().unwrap_or(0))
        ));
        Zval::Bool(false)
    }
}

#[cfg(not(target_os = "wasi"))]
fn chown_common(vm: &mut Vm, args: &mut CallArgs, name: &str, link: bool) -> Zval {
    let path = path_bytes(vm, &arg(args, 0));
    // filestat.c:482: a string argument is OWNER_NAME, a long one OWNER
    let (option, value) = match arg(args, 1).deref() {
        Zval::Str(s) => (2, Zval::Str(s.clone())),
        v => (3, Zval::Long(crate::vm::ops::to_long(&v))),
    };
    if let Some(ok) = meta_path(vm, &path, option, value.clone()) {
        return Zval::Bool(ok);
    }
    let user = match &value {
        // php_parse_user_uid_gid (fopen_wrappers.c): a name goes through getpwnam
        Zval::Str(s) => {
            let c = cstring(s.as_bytes());
            let pw = unsafe { libc::getpwnam(c.as_ptr()) };
            if pw.is_null() {
                vm.warn(format!(
                    "{name}(): Unable to find uid for {}",
                    s.to_string_lossy()
                ));
                return Zval::Bool(false);
            }
            unsafe { (*pw).pw_uid }
        }
        v => crate::vm::ops::to_long(v) as libc::uid_t,
    };
    let full = abs_path(vm, &path);
    let c = cstring(&full);
    let rc = unsafe {
        if link {
            libc::lchown(c.as_ptr(), user, u32::MAX)
        } else {
            libc::chown(c.as_ptr(), user, u32::MAX)
        }
    };
    if rc == 0 {
        vm.ext.stat_cache.clear();
        FAST_STAT_CACHE.with(|c| c.borrow_mut().1.clear());
        Zval::Bool(true)
    } else {
        let err = std::io::Error::last_os_error();
        vm.warn(format!(
            "{name}(): {}",
            os_error_text(err.raw_os_error().unwrap_or(0))
        ));
        Zval::Bool(false)
    }
}

#[cfg(not(target_os = "wasi"))]
fn chgrp_common(vm: &mut Vm, args: &mut CallArgs, name: &str, link: bool) -> Zval {
    let path = path_bytes(vm, &arg(args, 0));
    // filestat.c:341: a string argument is GROUP_NAME, a long one GROUP
    let (option, value) = match arg(args, 1).deref() {
        Zval::Str(s) => (4, Zval::Str(s.clone())),
        v => (5, Zval::Long(crate::vm::ops::to_long(&v))),
    };
    if let Some(ok) = meta_path(vm, &path, option, value.clone()) {
        return Zval::Bool(ok);
    }
    let grp = match &value {
        // php_parse_user_uid_gid (fopen_wrappers.c): a name goes through getgrnam
        Zval::Str(s) => {
            let c = cstring(s.as_bytes());
            let gr = unsafe { libc::getgrnam(c.as_ptr()) };
            if gr.is_null() {
                vm.warn(format!(
                    "{name}(): Unable to find gid for {}",
                    s.to_string_lossy()
                ));
                return Zval::Bool(false);
            }
            unsafe { (*gr).gr_gid }
        }
        v => crate::vm::ops::to_long(v) as libc::gid_t,
    };
    let full = abs_path(vm, &path);
    let c = cstring(&full);
    let rc = unsafe {
        if link {
            libc::lchown(c.as_ptr(), u32::MAX, grp)
        } else {
            libc::chown(c.as_ptr(), u32::MAX, grp)
        }
    };
    if rc == 0 {
        vm.ext.stat_cache.clear();
        FAST_STAT_CACHE.with(|c| c.borrow_mut().1.clear());
        Zval::Bool(true)
    } else {
        let err = std::io::Error::last_os_error();
        vm.warn(format!(
            "{name}(): {}",
            os_error_text(err.raw_os_error().unwrap_or(0))
        ));
        Zval::Bool(false)
    }
}

#[cfg(not(target_os = "wasi"))]
fn chown(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    chown_common(vm, args, "chown", false)
}
#[cfg(not(target_os = "wasi"))]
fn chgrp(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    chgrp_common(vm, args, "chgrp", false)
}
#[cfg(not(target_os = "wasi"))]
fn lchown(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    chown_common(vm, args, "lchown", true)
}
#[cfg(not(target_os = "wasi"))]
fn lchgrp(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    chgrp_common(vm, args, "lchgrp", true)
}

fn touch(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let path = path_bytes(vm, &arg(args, 0));
    if path.is_empty() {
        return Zval::Bool(false);
    }
    if check_open_basedir(vm, &path) {
        return Zval::Bool(false);
    }
    let null = |i: usize| !has_arg(args, i) || matches!(arg(args, i).deref(), Zval::Null);
    // filestat.c:632: the mtime/atime pair is validated before any wrapper runs
    if null(1) && !null(2) {
        vm.throw_error(
            "ValueError",
            "touch(): Argument #2 ($mtime) cannot be null when argument #3 ($atime) is an integer",
        );
        return Zval::Null;
    }
    // filestat.c:644: any wrapper but the plain-files one goes to
    // stream_metadata(PHP_STREAM_META_TOUCH, [modtime, actime])
    if let Some(class) = crate::builtins::streams::user_wrapper_class(vm, &path) {
        let mut times = Zval::arr(ZArray::new());
        if !(null(1) && null(2)) {
            let mtime = if null(1) {
                0
            } else {
                crate::vm::ops::to_long(&arg(args, 1))
            };
            let atime = if null(2) {
                mtime
            } else {
                crate::vm::ops::to_long(&arg(args, 2))
            };
            times = arr(ZArray::from_list(vec![
                Zval::Long(mtime),
                Zval::Long(atime),
            ]));
        }
        let ok = match super::userstream::new_wrapper(vm, &class, &None) {
            Some(mut us) => us.meta(
                vm,
                "stream_metadata",
                vec![Zval::Str(ZStr::new(path.clone())), Zval::Long(1), times],
            ),
            None => false,
        };
        return Zval::Bool(ok);
    }
    let full = abs_path(vm, &path);
    if std::fs::metadata(os_path(&full)).is_err() {
        // create the file, honoring umask
        match std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(os_path(&full))
        {
            Ok(_) => {
                #[cfg(not(target_os = "wasi"))]
                let _ = std::fs::set_permissions(
                    os_path(&full),
                    std::fs::Permissions::from_mode(0o666 & !vm.ext.umask),
                );
            }
            Err(e) => {
                let text = e.raw_os_error().map(os_error_text).unwrap_or(e.to_string());
                vm.warn(format!(
                    "touch(): Unable to create file {} because {text}",
                    String::from_utf8_lossy(&path)
                ));
                return Zval::Bool(false);
            }
        }
    }
    // filestat.c:664 — an omitted or null mtime/atime means "now", and the
    // args vec is default-filled (the declared default is null), so the check
    // must be for null, not for presence
    let mtime = match arg(args, 1).deref() {
        Zval::Null => now_secs(),
        v => crate::vm::ops::to_long(&v),
    };
    let atime = match arg(args, 2).deref() {
        Zval::Null => mtime,
        v => crate::vm::ops::to_long(&v),
    };
    match crate::platform::set_file_times(os_path(&full), atime, mtime) {
        Ok(()) => {
            // php_clear_stat_cache: the file the next stat must not be stale
            vm.ext.stat_cache.clear();
            FAST_STAT_CACHE.with(|c| c.borrow_mut().1.clear());
            Zval::Bool(true)
        }
        Err(err) => {
            vm.warn(format!(
                "touch(): Utime failed: {}",
                os_error_text(err.raw_os_error().unwrap_or(0))
            ));
            Zval::Bool(false)
        }
    }
}

fn now_secs() -> i64 {
    unsafe { libc::time(std::ptr::null_mut()) }
}

#[cfg(not(target_os = "wasi"))]
fn umask(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let old = vm.ext.umask;
    // file.c:1492 tests NUM_ARGS(), so a filled-in default mask is ignored
    let nargs = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0);
    if nargs > 0 {
        vm.ext.umask = crate::vm::ops::to_long(&arg(args, 0)) as u32 & 0o777;
        // umask(2) is process-global and racy: a concurrent worker's
        // open()/mkdir() could pick up this value. Serialize the call (the
        // window is tiny, but it is a correctness hole, not a perf one).
        static UMASK_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = UMASK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            libc::umask(vm.ext.umask as libc::mode_t);
        }
    }
    Zval::Long(old as i64)
}

/// `expand_filepath_ex` (main/fopen_wrappers.c:788): resolve a path against
/// `relative_to` (the VM cwd when None). `CWD_FILEPATH` only follows the
/// components that exist, so a nonexistent tail is kept verbatim; an empty
/// path is an error.
pub(crate) fn expand_filepath(vm: &Vm, path: &[u8], relative_to: Option<&[u8]>) -> Option<Vec<u8>> {
    if path.is_empty() {
        return None;
    }
    // expand_filepath_ex ignores `relative_to` for an absolute path
    let full = match relative_to.filter(|_| !path.starts_with(b"/")) {
        Some(dir) => {
            let mut out = dir.to_vec();
            if !out.ends_with(b"/") {
                out.push(b'/');
            }
            out.extend_from_slice(path);
            out
        }
        None => abs_path(vm, path),
    };
    // virtual_cwd rejects results that do not fit MAXPATHLEN (bug77396).
    if full.len() >= crate::platform::PATH_MAX as usize {
        return None;
    }
    let out = expand_kept_tail(&full, 0)?;
    if out.len() >= crate::platform::PATH_MAX as usize {
        return None;
    }
    Some(out)
}

/// The `CWD_FILEPATH` walk of `tsrm_realpath_r` (virtual_cwd.c:489):
/// existing components are canonicalized, the first one that is missing is
/// kept as written along with everything after it, so `nope/../f.txt` survives
/// while a trailing slash still requires the last component to be a directory.
pub(crate) fn expand_kept_tail(path: &[u8], depth: u32) -> Option<Vec<u8>> {
    if depth > 40 {
        return None; // LINK_MAX
    }
    let comps: Vec<&[u8]> = path.split(|&b| b == b'/').collect();
    let trailing = path.ends_with(b"/");
    let mut out: Vec<Vec<u8>> = Vec::new();
    let mut i = 0;
    while i < comps.len() {
        let comp = comps[i];
        if comp.is_empty() || comp == b"." {
            i += 1;
            continue;
        }
        if comp == b".." {
            out.pop();
            i += 1;
            continue;
        }
        let mut cur = b"/".to_vec();
        for c in &out {
            cur.extend_from_slice(c);
            cur.push(b'/');
        }
        cur.extend_from_slice(comp);
        let md = std::fs::symlink_metadata(os_path(&cur)).ok();
        match md {
            Some(md) if md.file_type().is_symlink() => {
                let target = std::fs::read_link(os_path(&cur)).ok()?;
                let tb = target.as_os_str().as_bytes();
                let mut rest = if tb.starts_with(b"/") {
                    tb.to_vec()
                } else {
                    let mut j = cur[..cur.len() - comp.len()].to_vec();
                    j.extend_from_slice(tb);
                    j
                };
                for c in &comps[i + 1..] {
                    rest.push(b'/');
                    rest.extend_from_slice(c);
                }
                return expand_kept_tail(&rest, depth + 1);
            }
            Some(md) => {
                // a non-final component has to be a directory
                if i + 1 != comps.len() && !md.is_dir() {
                    return None;
                }
                if trailing && i + 1 == comps.len() && !md.is_dir() {
                    return None;
                }
                out.push(comp.to_vec());
                i += 1;
            }
            None => {
                // the first missing component is kept as written; the walk goes
                // on so a later `..` can still pop it
                out.push(comp.to_vec());
                i += 1;
            }
        }
    }
    let mut res = b"/".to_vec();
    for (n, c) in out.iter().enumerate() {
        if n > 0 {
            res.push(b'/');
        }
        res.extend_from_slice(c);
    }
    // virtual_file_ex's add_slash puts the trailing slash back
    if trailing && res.last() != Some(&b'/') {
        res.push(b'/');
    }
    Some(res)
}

fn link_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let target = path_bytes(vm, &arg(args, 0));
    let link = path_bytes(vm, &arg(args, 1));
    // Z_PARAM_PATH rejects null bytes in either name (link.c:181)
    if target.contains(&0) || link.contains(&0) {
        vm.arg_value_error(
            if target.contains(&0) { 1 } else { 2 },
            "must not contain any null bytes",
        );
        return Zval::Bool(false);
    }
    // link.c:187: both paths must expand, then link(2) gets the original ones
    let (Some(dest), Some(source)) = (
        expand_filepath(vm, &target, None),
        expand_filepath(vm, &link, None),
    ) else {
        vm.warn("link(): No such file or directory");
        return Zval::Bool(false);
    };
    // link.c:198 checks the expanded destination first, then the source
    if check_open_basedir(vm, &dest) || check_open_basedir(vm, &source) {
        return Zval::Bool(false);
    }
    match std::fs::hard_link(os_path(&target), os_path(&link)) {
        Ok(()) => Zval::Bool(true),
        Err(e) => {
            let text = e.raw_os_error().map(os_error_text).unwrap_or(e.to_string());
            vm.warn(format!("link(): {text}"));
            Zval::Bool(false)
        }
    }
}

fn symlink_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let target = path_bytes(vm, &arg(args, 0));
    let link = path_bytes(vm, &arg(args, 1));
    // Z_PARAM_PATH rejects null bytes in either name (link.c:112)
    if target.contains(&0) || link.contains(&0) {
        vm.arg_value_error(
            if target.contains(&0) { 1 } else { 2 },
            "must not contain any null bytes",
        );
        return Zval::Bool(false);
    }
    // link.c:130: the link expands against the cwd, then the target expands
    // relative to the link's directory; both must succeed
    let Some(source) = expand_filepath(vm, &link, None) else {
        vm.warn("symlink(): No such file or directory");
        return Zval::Bool(false);
    };
    let mut dirname = source.clone();
    let n = dirname_in_place(&mut dirname);
    dirname.truncate(n);
    let Some(dest) = expand_filepath(vm, &target, Some(&dirname)) else {
        vm.warn("symlink(): No such file or directory");
        return Zval::Bool(false);
    };
    // link.c:133 checks the expanded destination first, then the source
    if check_open_basedir(vm, &dest) || check_open_basedir(vm, &source) {
        return Zval::Bool(false);
    }
    // symlink stores the target verbatim; the link path is the expanded one
    match crate::platform::symlink(os_path(&target), os_path(&source)) {
        Ok(()) => Zval::Bool(true),
        Err(e) => {
            let text = e.raw_os_error().map(os_error_text).unwrap_or(e.to_string());
            vm.warn(format!("symlink(): {text}"));
            Zval::Bool(false)
        }
    }
}

fn readlink_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let path = path_bytes(vm, &arg(args, 0));
    if check_open_basedir(vm, &path) {
        return Zval::Bool(false);
    }
    // link.c:61 readlinks the given name as-is: "" is ENOENT, not the cwd
    if path.is_empty() {
        vm.warn("readlink(): No such file or directory");
        return Zval::Bool(false);
    }
    match std::fs::read_link(os_path(&abs_path(vm, &path))) {
        Ok(p) => Zval::Str(ZStr::from(p.as_os_str().as_bytes().to_vec())),
        Err(e) => {
            let text = e.raw_os_error().map(os_error_text).unwrap_or(e.to_string());
            vm.warn(format!("readlink(): {}", text));
            Zval::Bool(false)
        }
    }
}

fn linkinfo(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let path = path_bytes(vm, &arg(args, 0));
    // link.c:85 checks the name's directory, not the name itself
    let mut dirname = path.clone();
    let n = dirname_in_place(&mut dirname);
    dirname.truncate(n);
    if check_open_basedir(vm, &dirname) {
        return Zval::Long(-1);
    }
    // link.c:100 lstats the name as given: "" is ENOENT, not the cwd
    if path.is_empty() {
        vm.warn("linkinfo(): No such file or directory");
        return Zval::Long(-1);
    }
    // link.c:100 is a bare VCWD_LSTAT: no wrapper is consulted
    match stat_local(&abs_path(vm, &path), false) {
        Ok(stat) => Zval::Long(stat.dev),
        Err(e) => {
            let text = e.raw_os_error().map(os_error_text).unwrap_or(e.to_string());
            vm.warn(format!("linkinfo(): {text}"));
            Zval::Long(-1)
        }
    }
}

fn tempnam(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let dir = path_bytes(vm, &arg(args, 0));
    let prefix = path_bytes(vm, &arg(args, 1));
    for (i, value) in [&dir, &prefix].iter().enumerate() {
        if value.contains(&0) {
            vm.arg_value_error(i + 1, "must not contain any null bytes");
            return Zval::Null;
        }
    }
    if !dir.is_empty() && check_open_basedir(vm, &dir) {
        return Zval::Bool(false);
    }
    // tempnam() uses the basename of the prefix, truncated to 63 bytes
    let pfx = php_basename(&prefix, b"");
    let pfx = &pfx[..pfx.len().min(63)];
    match open_temporary_fd(vm, &dir, pfx) {
        Some(p) => Zval::Str(ZStr::new(p)),
        None => Zval::Bool(false),
    }
}

/// `php_open_temporary_fd_ex` with `PHP_TMP_FILE_OPEN_BASEDIR_CHECK_ALWAYS`.
fn open_temporary_fd(vm: &mut Vm, dir: &[u8], pfx: &[u8]) -> Option<Vec<u8>> {
    if dir.is_empty() {
        return open_temporary_in_sys_dir(vm, pfx);
    }
    if check_open_basedir(vm, dir) {
        return None;
    }
    if let Some((_, path)) = do_open_temporary_file(vm, dir, pfx) {
        return Some(path);
    }
    vm.notice("tempnam(): file created in the system's temporary directory");
    open_temporary_in_sys_dir(vm, pfx)
}

fn open_temporary_in_sys_dir(vm: &mut Vm, pfx: &[u8]) -> Option<Vec<u8>> {
    let tmp = system_temporary_directory(vm);
    if check_open_basedir(vm, &tmp) {
        return None;
    }
    do_open_temporary_file(vm, &tmp, pfx).map(|(_, path)| path)
}

fn system_temporary_directory(vm: &Vm) -> Vec<u8> {
    let mut tmp = match vm.ini.get(b"sys_temp_dir".as_slice()) {
        Some(d) if !d.is_empty() => d.as_bytes().to_vec(),
        _ => std::env::temp_dir().as_os_str().as_bytes().to_vec(),
    };
    while tmp.last() == Some(&b'/') {
        tmp.pop();
    }
    tmp
}

/// `php_do_open_temporary_file`: realpath the directory, then `mkstemp`.
fn do_open_temporary_file(vm: &Vm, dir: &[u8], pfx: &[u8]) -> Option<(std::fs::File, Vec<u8>)> {
    let real = std::fs::canonicalize(os_path(&abs_path(vm, dir))).ok()?;
    let mut name = real.as_os_str().as_bytes().to_vec();
    if !name.ends_with(b"/") {
        name.push(b'/');
    }
    name.extend_from_slice(pfx);
    let mut rnd = [0u8; 8];
    crate::builtins::random::cspng(&mut rnd);
    let mut v = u64::from_ne_bytes(rnd);
    const B32: &[u8] = b"0123456789abcdefghijklmnopqrstuv";
    for _ in 0..13 {
        name.push(B32[(v % 32) as usize]);
        v /= 32;
    }
    let stem = name.len();
    const ALNUM: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    for _ in 0..100 {
        let mut r = [0u8; 6];
        crate::builtins::random::cspng(&mut r);
        name.truncate(stem);
        for c in r {
            name.push(ALNUM[(c % 62) as usize]);
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create_new(true);
        match crate::platform::open_with_mode(&mut options, os_path(&name), 0o600) {
            Ok(file) => return Some((file, name)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        }
    }
    None
}

fn tmpfile(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let dir = system_temporary_directory(vm);
    // php_stream_fopen_tmpfile creates the file with the default temp-file
    // flags. Access by path still uses the usual open_basedir checks.
    let Some((file, path)) = do_open_temporary_file(vm, &dir, b"php") else {
        return Zval::Bool(false);
    };
    let temporary_path = crate::resource::TemporaryStreamPath(os_path(&path).into());
    let stream = Stream {
        data: StreamData::File(file),
        temporary_path: Some(temporary_path),
        path: ZStr::new(path),
        mode: ZStr::from("r+b"),
        readable: true,
        writable: true,
        stream_type: "STDIO",
        wrapper_type: Some("plainfile"),
        chunk_size: crate::resource::CHUNK_SIZE,
        ..Stream::default()
    };
    make_resource(vm, ResourceKind::Stream(stream))
}

// ---- Group E: directory iteration (dir.c) ----

/// The `user-space-dir` stream behind a directory handle, if that is what it
/// is: a wrapper class's dir_* callbacks run on it.
fn user_dir_of<'a>(vm: &mut Vm, v: &'a Zval) -> Option<std::cell::RefMut<'a, Stream>> {
    let Zval::Resource(r) = v else { return None };
    let is_user = match &*r.kind.try_borrow().ok()? {
        ResourceKind::Stream(s) => matches!(s.data, StreamData::UserDir(_)),
        _ => false,
    };
    let _ = vm;
    if !is_user {
        return None;
    }
    Some(std::cell::RefMut::map(r.kind.borrow_mut(), |k| match k {
        ResourceKind::Stream(s) => s,
        _ => unreachable!(),
    }))
}

/// The entry names of a directory, or the errno the open failed with (SPL
/// reports it; opendir/scandir only warn).
pub(crate) fn dir_entries(vm: &mut Vm, path: &[u8]) -> Result<Vec<Vec<u8>>, std::io::Error> {
    // glob:// expands a pattern and lists the basenames it matched
    // (glob_wrapper.c:200)
    if path.len() >= 7 && path[..7].eq_ignore_ascii_case(b"glob://") {
        // the wrapper filters the matches through open_basedir itself
        // (glob_wrapper.c:265), so restricted paths simply drop out
        return Ok(glob_expand(vm, &path[7..], 0)
            .unwrap_or_default()
            .into_iter()
            .filter(|p| !check_open_basedir_ex(vm, p, false))
            .map(|p| match p.iter().rposition(|&c| c == b'/') {
                Some(i) => p[i + 1..].to_vec(),
                None => p,
            })
            .collect());
    }
    if path.len() >= 7 && path[..7].eq_ignore_ascii_case(b"phar://") {
        return super::phar::stream::read_dir(vm, path)
            .ok_or_else(|| std::io::Error::from_raw_os_error(libc::ENOENT));
    }
    let full = absolute_path(&vm.cwd, path);
    let rd = std::fs::read_dir(os_path(&full))?;
    let mut names = vec![b".".to_vec(), b"..".to_vec()];
    for e in rd.flatten() {
        names.push(e.file_name().into_vec());
    }
    Ok(names)
}

/// `php_stream_opendir` as the callers that discard the stream use it
/// (scandir, SPL): the stream is closed at once, but the id it registered
/// stays spent (list.c:36).
pub(crate) fn dir_entries_burning(
    vm: &mut Vm,
    path: &[u8],
) -> Result<Vec<Vec<u8>>, std::io::Error> {
    let names = dir_entries(vm, path)?;
    crate::resource::burn_resource_id(vm);
    Ok(names)
}

/// A userspace dir stream: `stream_wrapper_register()`'s `dir_opendir`.
fn is_user_dir(v: &Zval) -> bool {
    let Zval::Resource(r) = v else { return false };
    let Ok(k) = r.kind.try_borrow() else {
        return false;
    };
    matches!(&*k, ResourceKind::Stream(s) if matches!(s.data, StreamData::UserDir(_)))
}

/// `php_plain_files_dirstream_rewind` (plain_wrapper.c:1098): every seek on a
/// plain directory stream rewinds it and reports success. Phar dirs are
/// seekable and must not take this path (027.phpt).
pub(crate) fn dir_stream_rewind(v: &Zval) -> bool {
    let Zval::Resource(r) = v else { return false };
    if is_user_dir(v) {
        return false;
    }
    with_dirs(|d| match d.get_mut(&r.id) {
        Some(dir) if !dir.seekable => {
            dir.pos = 0;
            true
        }
        _ => false,
    })
}

/// `phar_dir_seek` (dirstream.c:58): SEEK_END is entry-count relative; a
/// negative absolute offset fails without moving the reported position
/// (027.phpt). Returns (ok, new_offset).
pub(crate) fn dir_stream_seek(v: &Zval, offset: i64, whence: i64) -> Option<(bool, i64)> {
    let Zval::Resource(r) = v else { return None };
    with_dirs(|d| {
        let dir = d.get_mut(&r.id)?;
        if !dir.seekable {
            return None;
        }
        let len = dir.names.len() as i64;
        let mut off = offset;
        if whence == 2 {
            // SEEK_END → SEEK_SET at count+offset
            off = len + offset;
        }
        // Leave pos alone on failure so ftell still reports the prior offset.
        if off < 0 {
            return Some((false, dir.pos as i64));
        }
        dir.pos = 0;
        let mut at = 0i64;
        while at < off && dir.pos < dir.names.len() {
            dir.pos += 1;
            at += 1;
        }
        Some((true, at))
    })
}

pub(crate) fn dir_stream_tell(v: &Zval) -> Option<i64> {
    let Zval::Resource(r) = v else { return None };
    with_dirs(|d| {
        let dir = d.get(&r.id)?;
        dir.seekable.then_some(dir.pos as i64)
    })
}

fn is_dir_stream(v: &Zval) -> bool {
    let Zval::Resource(r) = v else { return false };
    is_user_dir(v) || with_dirs(|d| d.contains_key(&r.id))
}

/// The directory stream inside a Directory object's `$handle`
/// (`php_dir_get_directory_stream_from_this`, dir.c:181).
fn dir_this_handle(vm: &mut Vm) -> Option<Zval> {
    let o = vm.this()?;
    let h = vm.read_property(&o, &ZStr::from("handle"), None, false);
    let Zval::Resource(r) = h.deref() else {
        vm.plain_error("Internal directory stream has been altered");
        return None;
    };
    // a closed resource no longer has the stream type (resource_dtor)
    let is_stream = matches!(r.kind.try_borrow().as_deref(), Ok(ResourceKind::Stream(_)));
    if !is_stream {
        let fname = vm.current_function_name();
        vm.type_error(format!(
            "{fname}(): cannot use Directory resource after it has been closed"
        ));
        return None;
    }
    if !is_dir_stream(&h) {
        vm.plain_error("Internal directory stream has been altered");
        return None;
    }
    Some(h.deref().clone())
}

/// `php_dir_get_directory_stream_from_user_arg` (dir.c:160): null means the
/// last opened directory stream, and only a dir stream is accepted.
fn dir_arg(vm: &mut Vm, v: &Zval) -> Option<Zval> {
    let v = if v.is_null() {
        let fname = vm.current_function_name();
        vm.deprecated(format!(
            "{fname}(): Passing null is deprecated, instead the last opened directory stream should be provided"
        ));
        let Some(d) = DEFAULT_DIR.with(|d| d.borrow().clone()) else {
            vm.type_error("No resource supplied");
            return None;
        };
        d
    } else {
        v.clone()
    };
    let Zval::Resource(r) = &v else {
        vm.arg_type_error(
            1,
            &format!("must be of type resource or null, {} given", v.value_name()),
        );
        return None;
    };
    if r.is_closed() {
        vm.arg_type_error(1, "must be an open stream resource");
        return None;
    }
    if !is_dir_stream(&v) {
        vm.arg_type_error(1, "must be a valid Directory resource");
        return None;
    }
    Some(v)
}

fn set_default_dir(z: &Zval) {
    DEFAULT_DIR.with(|d| *d.borrow_mut() = Some(z.clone()));
}

fn clear_default_dir(id: i64) {
    let is_default =
        DEFAULT_DIR.with(|d| matches!(d.borrow().as_ref(), Some(Zval::Resource(r)) if r.id == id));
    if is_default {
        DEFAULT_DIR.with(|d| *d.borrow_mut() = None);
    }
}

fn dir_close(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(h) = dir_this_handle(vm) else {
        return Zval::Null;
    };
    let Zval::Resource(r) = &h else {
        unreachable!()
    };
    let id = r.id;
    if let Some(mut s) = user_dir_of(vm, &h) {
        s.user_dir_closedir(vm);
    } else {
        with_dirs(|d| d.remove(&id));
    }
    *r.kind.borrow_mut() = ResourceKind::Closed;
    clear_default_dir(id);
    Zval::Null
}

fn dir_read(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    match dir_this_handle(vm) {
        Some(h) => readdir(vm, &mut CallArgs::from([h])),
        None => Zval::Bool(false),
    }
}

fn dir_rewind(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    if let Some(h) = dir_this_handle(vm) {
        rewinddir(vm, &mut CallArgs::from([h]));
    }
    Zval::Null
}

pub static DIRECTORY: super::BuiltinClass = super::BuiltinClass {
    name: "directory",
    methods: &[
        ("close", dir_close),
        ("read", dir_read),
        ("rewind", dir_rewind),
    ],
    create: None,
    // `dir_handlers.clone_obj = NULL` (dir.c): Directory cannot be cloned
    no_new: false,
    no_clone: true,
    inherit_to_implementors: false,
    on_inherit: None,
    ctor_error: Some("Cannot directly construct Directory, use dir() instead"),
};

/// `dir()` (dir.c:153): the Directory object around an opendir() handle.
fn dir_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let handle = opendir(vm, args, "dir");
    if !is_dir_stream(&handle) {
        return handle;
    }
    let Some(ce) = vm.find_class(b"Directory") else {
        return handle;
    };
    // object_init_ex: no constructor runs, so the ctor refusal does not apply
    let o = vm.instantiate_raw(&ce);
    let scope = Some(ce.clone());
    let path = path_bytes(vm, &arg(args, 0));
    vm.write_property_scoped(
        &o,
        &ZStr::from("path"),
        Zval::Str(ZStr::new(path)),
        scope.as_ref(),
        false,
    );
    vm.write_property_scoped(&o, &ZStr::from("handle"), handle, scope.as_ref(), false);
    Zval::Obj(o)
}

/// A directory handle is a stream resource (resource.rs has no dir variant on
/// this branch); its entries live in `dir_table`, keyed by the resource id.
#[cfg(not(target_os = "wasi"))]
fn dir_resource(vm: &mut Vm, names: Vec<Vec<u8>>) -> Zval {
    dir_resource_ex(vm, names, false)
}

fn dir_resource_ex(vm: &mut Vm, names: Vec<Vec<u8>>, seekable: bool) -> Zval {
    let z = make_resource(
        vm,
        ResourceKind::Stream(Stream {
            data: StreamData::Memory {
                buf: Vec::new(),
                pos: 0,
                smax: usize::MAX,
                spill: None,
            },
            path: ZStr::empty(),
            temporary_path: None,
            mode: ZStr::from("r"),
            readable: true,
            writable: false,
            eof: false,
            position: 0,
            // dir.c: php_stream_opendir's stream is the plain-file wrapper's
            // "dir" ops (plain_wrapper.c:1340). Phar dirs use "phar" instead.
            stream_type: if seekable { "phar_dir" } else { "dir" },
            wrapper_type: Some(if seekable { "phar" } else { "plainfile" }),
            wrapper_data: None,
            rbuf: Vec::new(),
            readbuflen: 0,
            dechunk: None,
            readpos: 0,
            writepos: 0,
            pending_read: None,
            buffered: false,
            context: None,
            persistent: false,
            read_filters: Vec::new(),
            write_filters: Vec::new(),
            chunk_size: crate::resource::CHUNK_SIZE,
        }),
    );
    let Zval::Resource(r) = &z else {
        unreachable!()
    };
    with_dirs(|d| {
        d.insert(
            r.id,
            DirData {
                names,
                pos: 0,
                seekable,
            },
        )
    });
    z
}

fn opendir_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    opendir(vm, args, "opendir")
}

/// `_php_do_opendir` (dir.c:108): the stream, opened the way
/// `php_stream_opendir` does, plus its entries.
fn opendir(vm: &mut Vm, args: &mut CallArgs, fname: &str) -> Zval {
    let path = path_bytes(vm, &arg(args, 0));
    let redirected = if fname == "opendir" {
        super::phar::stream::intercepted_dir(vm, &path)
    } else {
        None
    };
    let intercepted = redirected.is_some();
    let path = redirected.unwrap_or(path);
    // the plain-files dir opener rejects the path and leaves errno=EPERM;
    // php_stream_opendir then reports the failed open (streams.c:2254). The
    // glob wrapper opens with STREAM_DISABLE_OPEN_BASEDIR and filters the
    // matches itself (glob_wrapper.c:265), so it skips the check.
    let is_glob = path.len() >= 7 && path[..7].eq_ignore_ascii_case(b"glob://");
    if !is_glob && check_open_basedir(vm, &path) {
        vm.warn(format!(
            "{fname}({}): Failed to open directory: {}",
            String::from_utf8_lossy(&path),
            os_error_text(libc::EPERM)
        ));
        return Zval::Bool(false);
    }
    // php_stream_context_from_zval(zcontext, 0): creates the default context
    #[cfg(not(target_os = "wasi"))]
    let ctx = Some(if has_arg(args, 1) && !arg(args, 1).is_null() {
        let c = super::context::resolve(vm, args, 1, false);
        if vm.exception.is_some() {
            return Zval::Null;
        }
        c
    } else {
        super::context::default_context(vm)
    });
    // a registered wrapper class lists through its own dir_* methods
    if let Some(class) = super::streams::user_wrapper_class(vm, &path) {
        let z = super::streams::open_user_dir(vm, &path, &class, fname);
        if is_dir_stream(&z) {
            set_default_dir(&z);
        }
        return z;
    }
    // the ftp wrapper's dir_opener (ftp_fopen_wrapper.c:701)
    #[cfg(not(target_os = "wasi"))]
    if let Some(scheme) = crate::builtins::streams::path_scheme(&path)
        && (scheme.eq_ignore_ascii_case(b"ftp") || scheme.eq_ignore_ascii_case(b"ftps"))
    {
        return match super::ftp_wrapper::read_dir(vm, &path, &ctx) {
            Ok(names) => {
                let z = dir_resource(vm, names);
                set_default_dir(&z);
                z
            }
            Err(text) => {
                vm.warn(format!(
                    "{fname}({}): Failed to open directory: {text}",
                    String::from_utf8_lossy(&path)
                ));
                Zval::Bool(false)
            }
        };
    }
    // streams.c:2206: a wrapper without dir_opener logs "not implemented",
    // and the caption joins it; an empty path is rejected before any wrapper
    if path.is_empty() {
        return Zval::Bool(false);
    }
    let lower = path.to_ascii_lowercase();
    let mut open = path.clone();
    let text = if lower.starts_with(b"data:") {
        Some("not implemented".to_string())
    } else if let Some(scheme) = crate::builtins::streams::path_scheme(&path) {
        let s = scheme.to_ascii_lowercase();
        if !wrapper_known(vm, &path) {
            warn_unknown_wrapper(vm, fname, &path);
            Some(os_error_text(libc::ENOENT))
        } else if s != b"file" && s != b"glob" {
            Some("not implemented".to_string())
        } else if s == b"file" {
            // streams.c:2066: path_for_open drops the scheme and keeps one slash
            let localhost = lower.starts_with(b"file://localhost/");
            if !localhost && path.len() > 7 && path[7] != b'/' {
                vm.warn(format!(
                    "{fname}(): Remote host file access not supported, {}",
                    String::from_utf8_lossy(&path)
                ));
                Some("no suitable wrapper could be found".to_string())
            } else {
                let rest = if localhost { &path[16..] } else { &path[5..] };
                let mut i = rest.iter().position(|&c| c != b'/').unwrap_or(rest.len());
                i = i.saturating_sub(1);
                open = rest[i..].to_vec();
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    let names = match text {
        Some(t) => Err(t),
        None => dir_entries(vm, &open)
            .map_err(|e| os_error_text(e.raw_os_error().unwrap_or(libc::ENOENT))),
    };
    // the phar / prx wrappers answer their own dir_opendir
    let names = if lower.starts_with(b"prx://")
        && let Some(bundle) = &vm.prx_bundle
    {
        match bundle.list_dir(&path) {
            Some(n) => Ok(n),
            None => Err("No such file or directory".to_string()),
        }
    } else if lower.starts_with(b"phar://") {
        super::phar::stream::open_dir(vm, &path)
    } else {
        names
    };
    let phar_dir = lower.starts_with(b"phar://");
    match names {
        Ok(names) => {
            let z = dir_resource_ex(vm, names, phar_dir);
            if !intercepted {
                set_default_dir(&z);
            }
            z
        }
        Err(text) => {
            vm.warn(format!(
                "{fname}({}): Failed to open directory: {text}",
                String::from_utf8_lossy(&path)
            ));
            Zval::Bool(false)
        }
    }
}

struct DirData {
    names: Vec<Vec<u8>>,
    pos: usize,
    /// Phar dirstreams implement real seek (dirstream.c); plain dirs only rewind.
    seekable: bool,
}

fn readdir(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(v) = dir_arg(vm, &v) else {
        return Zval::Null;
    };
    if let Some(mut s) = user_dir_of(vm, &v) {
        return match s.user_dir_read(vm) {
            Some(name) => Zval::Str(ZStr::new(name)),
            None => Zval::Bool(false),
        };
    }
    let Zval::Resource(r) = &v else {
        unreachable!()
    };
    with_dirs(|dirs| {
        let d = dirs.get_mut(&r.id).unwrap();
        if d.pos >= d.names.len() {
            return Zval::Bool(false);
        }
        let name = d.names[d.pos].clone();
        d.pos += 1;
        // php_stream_dirent.d_name is MAXPATHLEN bytes; phar_dir_read returns 0
        // (readdir false) when the name does not fit, after advancing (GHSA-jqcx).
        if name.len() >= crate::platform::PATH_MAX as usize {
            return Zval::Bool(false);
        }
        Zval::Str(ZStr::new(name))
    })
}

fn rewinddir(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(v) = dir_arg(vm, &v) else {
        return Zval::Null;
    };
    if let Some(mut s) = user_dir_of(vm, &v) {
        s.user_dir_rewind(vm);
        return Zval::Null;
    }
    let Zval::Resource(r) = &v else {
        unreachable!()
    };
    with_dirs(|d| d.get_mut(&r.id).unwrap().pos = 0);
    Zval::Null
}

fn closedir(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(v) = dir_arg(vm, &v) else {
        return Zval::Null;
    };
    let Zval::Resource(r) = &v else {
        unreachable!()
    };
    let id = r.id;
    if let Some(mut s) = user_dir_of(vm, &v) {
        s.user_dir_closedir(vm);
    } else {
        with_dirs(|d| d.remove(&id));
    }
    *r.kind.borrow_mut() = ResourceKind::Closed;
    clear_default_dir(id);
    Zval::Null
}

/// `php_stream_scandir` (streams.c:2520): list through `php_stream_opendir`,
/// which a userspace wrapper serves with its own `dir_*` methods.
fn scandir_entries(vm: &mut Vm, path: &[u8]) -> Result<Vec<Vec<u8>>, std::io::Error> {
    if path.len() >= 6
        && path[..6].eq_ignore_ascii_case(b"prx://")
        && let Some(bundle) = &vm.prx_bundle
    {
        return bundle
            .list_dir(path)
            .ok_or_else(|| std::io::Error::from_raw_os_error(libc::ENOENT));
    }
    let Some(class) = super::streams::user_wrapper_class(vm, path) else {
        return dir_entries_burning(vm, path);
    };
    let z = super::streams::open_user_dir(vm, path, &class, "scandir");
    let mut s = match user_dir_of(vm, &z) {
        Some(s) => s,
        None => return Err(std::io::Error::from_raw_os_error(libc::ENOENT)),
    };
    let mut names = Vec::new();
    while let Some(name) = s.user_dir_read(vm) {
        names.push(name);
    }
    s.user_dir_closedir(vm);
    drop(s);
    if let Zval::Resource(r) = &z {
        *r.kind.borrow_mut() = ResourceKind::Closed;
    }
    Ok(names)
}

fn scandir(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let path = path_bytes(vm, &arg(args, 0));
    // the refused stream open reports EPERM, then php_stream_scandir
    // reports the leftover errno (streams.c:2254, dir.c:557)
    if check_open_basedir(vm, &path) {
        vm.warn(format!(
            "scandir({}): Failed to open directory: {}",
            String::from_utf8_lossy(&path),
            os_error_text(libc::EPERM)
        ));
        vm.warn(format!(
            "scandir(): (errno {}): {}",
            libc::EPERM,
            os_error_text(libc::EPERM)
        ));
        return Zval::Bool(false);
    }
    let order = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        0
    };
    if has_arg(args, 2) && !arg(args, 2).is_null() {
        super::context::resolve(vm, args, 2, false);
        if vm.exception.is_some() {
            return Zval::Null;
        }
    }
    if path.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    let mut names = match scandir_entries(vm, &path) {
        Ok(n) => n,
        Err(e) => {
            let code = e.raw_os_error().unwrap_or(libc::ENOENT);
            vm.warn(format!(
                "scandir({}): Failed to open directory: {}",
                String::from_utf8_lossy(&path),
                os_error_text(code)
            ));
            // php_stream_scandir failed: dir.c:557 reports the leftover errno
            vm.warn(format!(
                "scandir(): (errno {code}): {}",
                os_error_text(code)
            ));
            return Zval::Bool(false);
        }
    };
    // PHP_SCANDIR_SORT_ASCENDING is 0 and SORT_NONE 2; any other value sorts
    // descending (dir.c:549)
    if order == 0 {
        names.sort();
    } else if order != 2 {
        names.sort();
        names.reverse();
    }
    let mut a = ZArray::new();
    for n in names {
        a.push(Zval::Str(ZStr::new(n)));
    }
    arr(a)
}

// ---- Group F: misc ----

fn glob_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let pattern = path_bytes(vm, &arg(args, 0));
    if pattern.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Bool(false);
    }
    let flags = if has_arg(args, 1) {
        crate::vm::ops::to_long(&arg(args, 1))
    } else {
        0
    };
    if pattern.len() >= crate::platform::PATH_MAX as usize {
        vm.warn(format!(
            "glob(): Pattern exceeds the maximum allowed length of {} characters",
            crate::platform::PATH_MAX
        ));
        return Zval::Bool(false);
    }
    if flags & crate::glob::AVAILABLE != flags {
        vm.warn(
            "glob(): At least one of the passed flags is invalid or not supported on this platform",
        );
        return Zval::Bool(false);
    }
    let Ok(names) = glob_expand(vm, &pattern, flags) else {
        return Zval::Bool(false);
    };
    let mut a = ZArray::new();
    // each match is checked silently; a fully filtered result is false
    // (dir.c:483-518)
    let mut basedir_limit = false;
    for n in names {
        if check_open_basedir_ex(vm, &n, false) {
            basedir_limit = true;
            continue;
        }
        a.push(Zval::Str(ZStr::new(n)));
    }
    if basedir_limit && a.is_empty() {
        return Zval::Bool(false);
    }
    arr(a)
}

/// `php_glob` over a pattern, reporting paths the way `glob()` does: relative
/// to the cwd when the pattern was relative.
fn glob_expand(vm: &mut Vm, pattern: &[u8], flags: i64) -> Result<Vec<Vec<u8>>, i32> {
    let c = cstring(pattern);
    let mut names = crate::glob::expand(vm.cwd.as_bytes(), &c, flags as i32)?;
    if flags & crate::glob::ONLYDIR != 0 {
        names.retain(|path| {
            std::fs::metadata(os_path(&abs_path(vm, path))).is_ok_and(|m| m.is_dir())
        });
    }
    Ok(names)
}

#[cfg(not(target_os = "wasi"))]
fn fnmatch_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let pat = path_bytes(vm, &arg(args, 0));
    let name = path_bytes(vm, &arg(args, 1));
    // Z_PARAM_PATH rejects null bytes in either argument (file.c:2247)
    if pat.contains(&0) || name.contains(&0) {
        vm.arg_value_error(
            if pat.contains(&0) { 1 } else { 2 },
            "must not contain any null bytes",
        );
        return Zval::Bool(false);
    }
    // file.c:2254: both are checked against MAXPATHLEN, filename first
    let maxpathlen = crate::platform::PATH_MAX as usize;
    if name.len() >= maxpathlen {
        vm.warn(format!(
            "fnmatch(): Filename exceeds the maximum allowed length of {maxpathlen} characters"
        ));
        return Zval::Bool(false);
    }
    if pat.len() >= maxpathlen {
        vm.warn(format!(
            "fnmatch(): Pattern exceeds the maximum allowed length of {maxpathlen} characters"
        ));
        return Zval::Bool(false);
    }
    let flags = if has_arg(args, 2) {
        crate::vm::ops::to_long(&arg(args, 2))
    } else {
        0
    };
    // the FNM_* constants are the system's; php passes them straight through
    // (ext/standard/file.c:2263), case folding included via FNM_CASEFOLD
    let pc = cstring(&pat);
    let nc = cstring(&name);
    Zval::Bool(unsafe { libc::fnmatch(pc.as_ptr(), nc.as_ptr(), flags as i32) } == 0)
}

#[cfg(not(target_os = "wasi"))]
fn flock_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let op = crate::vm::ops::to_long(&arg(args, 1));
    let act_of = op & 3;
    if !(1..=3).contains(&act_of) {
        // php_flock_common validates before php_stream_lock (file.c:192)
        vm.arg_value_error(2, "must be one of LOCK_SH, LOCK_EX, or LOCK_UN");
        return Zval::Bool(false);
    }
    if has_arg(args, 2)
        && let Zval::Ref(r) = &(*args.at(2))
    {
        // TRY_ASSIGN_REF_LONG(wouldblock, 0) before the lock attempt
        *r.0.val.borrow_mut() = Zval::Long(0);
    }
    use std::os::fd::AsRawFd;
    let fd = match &s.data {
        #[cfg(all(unix, feature = "ext-ev"))]
        StreamData::EvFd { fd, .. } => fd.number(),
        #[cfg(feature = "ext-zlib")]
        StreamData::Gz(g) => {
            // the gzio ops forward LOCKING to the inner stream
            let StreamData::File(f) = &g.inner.data else {
                return Zval::Bool(false);
            };
            f.as_raw_fd()
        }
        _ => {
            let StreamData::File(f) = &s.data else {
                if let StreamData::User(us) = &mut s.data {
                    // php_stream_lock (php_streams.h:479) is set_option(LOCKING)
                    // routed to the wrapper's stream_lock (userspace.c:872)
                    // PHP_LOCK_SH/EX/UN are 1/2/3 (flock_compat.h:46), unlike the
                    // platform LOCK_* values
                    let act = act_of | if op & 4 != 0 { 4 } else { 0 };
                    let failed = us.set_locking(vm, act) != 0;
                    return Zval::Bool(!failed);
                }
                // every other ops lacks set_option LOCKING: NOTIMPL, a silent false
                return Zval::Bool(false);
            };
            f.as_raw_fd()
        }
    };
    let mut lop = 0;
    if op & 1 != 0 {
        lop |= libc::LOCK_SH;
    }
    if op & 2 != 0 {
        lop |= libc::LOCK_EX;
    }
    if act_of == 3 {
        lop = libc::LOCK_UN;
    }
    if op & 4 != 0 {
        lop |= libc::LOCK_NB;
    }
    drop(s);
    let rc = unsafe { libc::flock(fd, lop) };
    if rc == 0 {
        return Zval::Bool(true);
    }
    if op != 0
        && std::io::Error::last_os_error().raw_os_error() == Some(libc::EWOULDBLOCK)
        && has_arg(args, 2)
        && let Zval::Ref(r) = &(*args.at(2))
    {
        *r.0.val.borrow_mut() = Zval::Long(1);
    }
    Zval::Bool(false)
}

fn fsync_common(vm: &mut Vm, args: &mut CallArgs, data: bool) -> Zval {
    let v = arg(args, 0);
    #[allow(unused_mut)]
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    #[cfg(all(unix, feature = "ext-ev"))]
    if matches!(s.data, StreamData::EvFd { .. }) {
        let (fd, unread, flushed, _initialize_stream_cast) = s.prepare_ev_sync(vm);
        drop(s);
        #[cfg(target_os = "linux")]
        if _initialize_stream_cast && let Zval::Resource(resource) = &v {
            super::ev::fd::initialize_stream_cast(vm, resource);
        }
        if unread > 0 {
            let fname = vm.current_function_name();
            vm.warn(format!(
                "{fname}(): {unread} bytes of buffered data lost during stream conversion!"
            ));
        }
        return Zval::Bool(flushed && super::ev::fd::sync(fd, data));
    }
    // only the plain wrapper answers SYNC_API; the zlib ops return NOTIMPL
    use std::os::fd::AsRawFd;
    let fd = match &s.data {
        StreamData::File(file) => file.as_raw_fd(),
        _ => {
            drop(s);
            let fname = vm.current_function_name();
            vm.warn(format!("{fname}(): Can't fsync this stream!"));
            return Zval::Bool(false);
        }
    };
    let rc = unsafe {
        if data {
            // libc doesn't export fdatasync on every target; fsync covers it
            libc::fsync(fd)
        } else {
            libc::fsync(fd)
        }
    };
    Zval::Bool(rc == 0)
}

fn fsync(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    fsync_common(vm, args, false)
}
fn fdatasync(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    fsync_common(vm, args, true)
}

fn stream_set_write_buffer(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    set_buffer(vm, args, 3)
}

fn stream_set_read_buffer(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    set_buffer(vm, args, 2)
}

/// `stream_set_write_buffer` / `stream_set_read_buffer` (streamsfuncs.c:1414,
/// :1471): 0 on success, EOF otherwise. `option` is WRITE_BUFFER (3) or
/// READ_BUFFER (2).
fn set_buffer(vm: &mut Vm, args: &mut CallArgs, option: i64) -> Zval {
    let v = arg(args, 0);
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Long(-1);
    };
    // a user-space stream forwards it to the wrapper's stream_set_option
    // (userspace.c:996): value is BUFFER_NONE/FULL, arg2 the size (BUFSIZ
    // when there is none)
    if let crate::resource::StreamData::User(us) = &mut s.data {
        let size = crate::vm::ops::to_long(&arg(args, 1));
        // BUFFER_NONE still passes BUFSIZ as ptrparam (userspace.c:1006)
        let (value, arg2) = if size == 0 {
            (0, Some(crate::platform::STDIO_BUFFER_SIZE))
        } else {
            (2, Some(size))
        };
        let ok = us.set_option(vm, option, value, arg2);
        return Zval::Long(if ok { 0 } else { -1 });
    }
    #[cfg(all(unix, feature = "ext-ev"))]
    if let StreamData::EvFd {
        read_unbuffered,
        stdio,
        ..
    } = &mut s.data
    {
        let size = crate::vm::ops::to_long(&arg(args, 1));
        if option == 2 {
            *read_unbuffered = size == 0;
            return Zval::Long(0);
        }
        if let Some(stdio) = stdio.file_mut() {
            return Zval::Long(if stdio.set_buffer(size as usize) {
                0
            } else {
                -1
            });
        }
    }
    // READ_BUFFER is streams.c's fallback for every op that does not
    // implement it, so it always succeeds. WRITE_BUFFER needs a stdio FILE*
    // (plain_wrapper.c:748): the stdio constants and popen have one, an
    // fd-based file and a proc_open pipe do not.
    let ok = if option == 2 {
        true
    } else {
        matches!(
            s.data,
            crate::resource::StreamData::Stdout | crate::resource::StreamData::Stderr
        ) || s.data.is_popen()
    };
    Zval::Long(if ok { 0 } else { -1 })
}

#[cfg(not(target_os = "wasi"))]
fn disk_space(vm: &mut Vm, args: &mut CallArgs, free: bool) -> Zval {
    // Z_PARAM_PATH (filestat.c:246) rejects null bytes before anything else
    let name = vm.current_function_name();
    let path = path_bytes(vm, &arg(args, 0));
    if path.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    // filestat.c:259 expands first, and the check quotes that path; "" is a
    // silent false
    let Some(full) = expand_filepath(vm, &path, None) else {
        return Zval::Bool(false);
    };
    if super::fs::check_open_basedir(vm, &full) {
        return Zval::Bool(false);
    }
    let c = cstring(&full);
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        vm.warn(format!(
            "{name}(): {}",
            os_error_text(std::io::Error::last_os_error().raw_os_error().unwrap_or(0))
        ));
        return Zval::Bool(false);
    }
    let blocks = if free { st.f_bavail } else { st.f_blocks };
    let unit = if st.f_frsize != 0 {
        st.f_frsize
    } else {
        st.f_bsize
    };
    Zval::Double(blocks as f64 * unit as f64)
}

#[cfg(not(target_os = "wasi"))]
fn disk_free_space(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    disk_space(vm, args, true)
}
#[cfg(not(target_os = "wasi"))]
fn disk_total_space(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    disk_space(vm, args, false)
}

fn deprecated_false(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let name = vm.current_function_name();
    vm.deprecated(format!("{name}(): is deprecated"));
    Zval::Bool(false)
}

/// delete(): an old alias of unlink that warns first.
fn delete_fn(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    vm.deprecated("delete(): is deprecated, use unlink() instead");
    unlink(vm, args)
}

/// fscanf: a line at a time through `php_sscanf_internal` (file.c:929).
fn fscanf(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let v = arg(args, 0);
    // fetch_resource2 with the File-Handle type name (file.c:945)
    if let Zval::Resource(r) = &v
        && r.borrow_stream().is_none()
    {
        vm.throw_error(
            "TypeError",
            "fscanf(): supplied resource is not a valid File-Handle resource",
        );
        return Zval::Null;
    }
    let Some(mut s) = stream_of(vm, &v) else {
        return Zval::Bool(false);
    };
    let fmt = path_bytes(vm, &arg(args, 1));
    let Some(line) = s.read_line(1024 * 1024, vm) else {
        return Zval::Bool(false);
    };
    drop(s);
    let vars = if args.len() > 2 {
        Some(&args.slice(2..))
    } else {
        None
    };
    super::scanf::scan_internal(vm, &line, &fmt, vars)
}

#[cfg(not(target_os = "wasi"))]
use std::os::unix::fs::PermissionsExt;

/// Path `libc::ftok` should stat. PHP's `chdir` updates the process cwd;
/// this engine keeps that directory in `vm.cwd`, so a relative pathname is
/// joined first. The key depends only on device and inode.
#[cfg(not(target_os = "wasi"))]
fn ftok_syscall_path(vm: &Vm, path: &[u8]) -> Vec<u8> {
    if path.starts_with(b"/") {
        return path.to_vec();
    }
    let mut out = vm.cwd.as_bytes().to_vec();
    if !out.ends_with(b"/") {
        out.push(b'/');
    }
    out.extend_from_slice(path);
    out
}

/// `ext/standard/ftok.c` — pathname + project id → System V IPC key.
#[cfg(not(target_os = "wasi"))]
fn ftok(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Zval::Str(pathname) = arg(args, 0) else {
        return Zval::Null;
    };
    let Zval::Str(proj) = arg(args, 1) else {
        return Zval::Null;
    };
    let path_bytes = pathname.as_bytes();
    // Z_PARAM_PATH also rejects NUL during ZPP (zpp_path_arg). This covers a
    // string produced by coercion, which is checked only after that pass.
    if path_bytes.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    // argument_must_not_be_empty_error(1)
    if path_bytes.is_empty() {
        vm.arg_value_error(1, "must not be empty");
        return Zval::Null;
    }
    if proj.len() != 1 {
        vm.arg_value_error(2, "must be a single character");
        return Zval::Null;
    }
    if check_open_basedir(vm, path_bytes) {
        return Zval::Long(-1);
    }
    let id = i32::from(proj.as_bytes()[0]);
    let path = cstring(&ftok_syscall_path(vm, path_bytes));
    let key = unsafe { libc::ftok(path.as_ptr(), id) };
    if key == -1 {
        let code = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        vm.warn(format!("ftok(): ftok() failed - {}", os_error_text(code)));
    }
    // key_t is a signed 32-bit int; PHP returns it as an integer.
    Zval::Long(i64::from(key))
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("standard", basename(
        php_param!(path: string),
        php_param!(suffix: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"")))))
    ) -> string),
    php_function!("standard", dirname(php_param!(path: string), php_param!(levels: int = php_default!(1))) -> string),
    php_function!("standard", pathinfo(
        php_param!(path: string),
        php_param!(flags: int = php_constant_default!(PATHINFO_ALL))
    ) -> (string|array)),
    php_function!("standard", realpath(php_param!(path: string)) -> (false|string)),
    #[cfg(not(target_os = "wasi"))]
    php_function!("standard", ftok(php_param!(filename: string), php_param!(project_id: string)) -> int),
    php_function!("standard", realpath_cache_get() -> array),
    php_function!("standard", realpath_cache_size() -> int),
    php_function!("standard", file_get_contents(
        php_param!(filename: string),
        php_param!(use_include_path: bool = php_default!(false)),
        php_param!(context: none = php_default!(null)),
        php_param!(offset: int = php_default!(0)),
        php_param!(length: (null|int) = php_default!(null))
    ) -> (false|string)),
    php_function!("standard", get_meta_tags(
        php_param!(filename: string),
        php_param!(use_include_path: bool = php_default!(false))
    ) -> (false|array)),
    php_function!("standard", file_put_contents(
        php_param!(filename: string),
        php_param!(data: mixed),
        php_param!(flags: int = php_default!(0)),
        php_param!(context: none = php_default!(null))
    ) -> (false|int)),
    php_function!("standard", file(
        php_param!(filename: string),
        php_param!(flags: int = php_default!(0)),
        php_param!(context: none = php_default!(null))
    ) -> (false|array)),
    php_function!("standard", readfile(
        php_param!(filename: string),
        php_param!(use_include_path: bool = php_default!(false)),
        php_param!(context: none = php_default!(null))
    ) -> (false|int)),
    php_function!("standard", fpassthru(php_param!(stream: none)) -> int),
    php_function!("standard", filesize(php_param!(filename: string)) -> (false|int)),
    php_function!("standard", filemtime(php_param!(filename: string)) -> (false|int)),
    php_function!("standard", fileatime(php_param!(filename: string)) -> (false|int)),
    php_function!("standard", filectime(php_param!(filename: string)) -> (false|int)),
    php_function!("standard", fileowner(php_param!(filename: string)) -> (false|int)),
    php_function!("standard", filegroup(php_param!(filename: string)) -> (false|int)),
    php_function!("standard", fileperms(php_param!(filename: string)) -> (false|int)),
    php_function!("standard", fileinode(php_param!(filename: string)) -> (false|int)),
    php_function!("standard", filetype(php_param!(filename: string)) -> (false|string)),
    php_function!("standard", file_exists(php_param!(filename: string)) -> bool),
    php_function!("standard", is_file(php_param!(filename: string)) -> bool),
    php_function!("standard", is_dir(php_param!(filename: string)) -> bool),
    php_function!("standard", is_link(php_param!(filename: string)) -> bool),
    php_function!("standard", is_readable(php_param!(filename: string)) -> bool),
    php_function!("standard", is_writable(php_param!(filename: string)) -> bool),
    php_function!("standard", is_writeable(php_param!(filename: string)) -> bool),
    php_function!("standard", is_executable(php_param!(filename: string)) -> bool),
    php_function!("standard", stat(php_param!(filename: string)) -> (false|array)),
    php_function!("standard", lstat(php_param!(filename: string)) -> (false|array)),
    php_function!("standard", fstat(php_param!(stream: none)) -> (false|array)),
    php_function!("standard", clearstatcache(
        php_param!(clear_realpath_cache: bool = php_default!(false)),
        php_param!(filename: string = ("''", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"")))))
    ) -> void),
    php_function!("standard", mkdir(
        php_param!(directory: string),
        php_param!(permissions: int = php_default!(511)),
        php_param!(recursive: bool = php_default!(false)),
        php_param!(context: none = php_default!(null))
    ) -> bool),
    php_function!("standard", rmdir(
        php_param!(directory: string),
        php_param!(context: none = php_default!(null))
    ) -> bool),
    php_function!("standard", unlink(
        php_param!(filename: string),
        php_param!(context: none = php_default!(null))
    ) -> bool),
    php_function!("standard", "rename" => rename_fn(
        php_param!(from: string),
        php_param!(to: string),
        php_param!(context: none = php_default!(null))
    ) -> bool),
    php_function!("standard", "copy" => copy_fn(
        php_param!(from: string),
        php_param!(to: string),
        php_param!(context: none = php_default!(null))
    ) -> bool),
    php_function!("standard", chmod(php_param!(filename: string), php_param!(permissions: int)) -> bool),
    #[cfg(not(target_os = "wasi"))]
    php_function!("standard", chown(php_param!(filename: string), php_param!(user: (int|string))) -> bool),
    #[cfg(not(target_os = "wasi"))]
    php_function!("standard", chgrp(php_param!(filename: string), php_param!(group: (int|string))) -> bool),
    #[cfg(not(target_os = "wasi"))]
    php_function!("standard", lchown(php_param!(filename: string), php_param!(user: (int|string))) -> bool),
    #[cfg(not(target_os = "wasi"))]
    php_function!("standard", lchgrp(php_param!(filename: string), php_param!(group: (int|string))) -> bool),
    php_function!("standard", touch(
        php_param!(filename: string),
        php_param!(mtime: (null|int) = php_default!(null)),
        php_param!(atime: (null|int) = php_default!(null))
    ) -> bool),
    #[cfg(not(target_os = "wasi"))]
    php_function!("standard", umask(php_param!(mask: (null|int) = php_default!(null))) -> int),
    php_function!("standard", "link" => link_fn(php_param!(target: string), php_param!(link: string)) -> bool),
    php_function!("standard", "symlink" => symlink_fn(php_param!(target: string), php_param!(link: string)) -> bool),
    php_function!("standard", "readlink" => readlink_fn(php_param!(path: string)) -> (false|string)),
    php_function!("standard", linkinfo(php_param!(path: string)) -> (false|int)),
    php_function!("standard", tempnam(php_param!(directory: string), php_param!(prefix: string)) -> (false|string)),
    php_function!("standard", tmpfile() -> none),
    php_function!("standard", "opendir" => opendir_fn(
        php_param!(directory: string),
        php_param!(context: none = php_default!(null))
    ) -> none),
    php_function!("standard", "dir" => dir_fn(
        php_param!(directory: string),
        php_param!(context: none = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Directory"))] }]),
    php_function!("standard", readdir(php_param!(dir_handle: none = php_default!(null))) -> (false|string)),
    php_function!("standard", rewinddir(php_param!(dir_handle: none = php_default!(null))) -> void),
    php_function!("standard", closedir(php_param!(dir_handle: none = php_default!(null))) -> void),
    php_function!("standard", scandir(
        php_param!(directory: string),
        php_param!(sorting_order: int = php_constant_default!(SCANDIR_SORT_ASCENDING)),
        php_param!(context: none = php_default!(null))
    ) -> (false|array)),
    php_function!("standard", "glob" => glob_fn(
        php_param!(pattern: string),
        php_param!(flags: int = php_default!(0))
    ) -> (false|array)),
    #[cfg(not(target_os = "wasi"))]
    php_function!("standard", "fnmatch" => fnmatch_fn(
        php_param!(pattern: string),
        php_param!(filename: string),
        php_param!(flags: int = php_default!(0))
    ) -> bool),
    #[cfg(not(target_os = "wasi"))]
    php_function!("standard", "flock" => flock_fn(
        php_param!(stream: none),
        php_param!(operation: int),
        php_param!(&would_block: none = php_default!(null))
    ) -> bool),
    php_function!("standard", fsync(php_param!(stream: none)) -> bool),
    php_function!("standard", fdatasync(php_param!(stream: none)) -> bool),
    php_function!("standard", stream_set_write_buffer(php_param!(stream: none), php_param!(size: int)) -> int),
    php_function!("standard", "set_file_buffer" => stream_set_write_buffer(
        php_param!(stream: none),
        php_param!(size: int)
    ) -> int),
    php_function!("standard", stream_set_read_buffer(php_param!(stream: none), php_param!(size: int)) -> int),
    #[cfg(not(target_os = "wasi"))]
    php_function!("standard", disk_free_space(php_param!(directory: string)) -> (false|float)),
    #[cfg(not(target_os = "wasi"))]
    php_function!("standard", "diskfreespace" => disk_free_space(php_param!(directory: string)) -> (false|float)),
    #[cfg(not(target_os = "wasi"))]
    php_function!("standard", disk_total_space(php_param!(directory: string)) -> (false|float)),
    crate::builtins::signatures::Function {
        name: "fgetss",
        module: "standard",
        handler: deprecated_false,
        signature: None,
    },
    php_function!("standard", "is_uploaded_file" => deprecated_false(php_param!(filename: string)) -> bool),
    php_function!("standard", "move_uploaded_file" => deprecated_false(
        php_param!(from: string),
        php_param!(to: string)
    ) -> bool),
    crate::builtins::signatures::Function {
        name: "delete",
        module: "standard",
        handler: delete_fn,
        signature: None,
    },
    php_function!("standard", fscanf(
        php_param!(stream: none),
        php_param!(format: string),
        php_param!(&...vars: mixed)
    ) -> (null|false|int|array)),
];
