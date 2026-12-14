//! The `phar://` stream wrapper (`ext/phar/stream.c`, `dirstream.c`) plus the
//! stat/url paths `fs.rs` routes here.
//!
//! The wrapper boundary lives in this module: `streams.rs` hands every
//! `phar://` URL to `open`, and `fs.rs` asks `stat_url`/`read_dir` before it
//! falls back to the filesystem. Nothing else knows the archive layout.

use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

use super::{
    Archive, Entry, MountTarget, PHAR_ENT_PERM_MASK, entry_bytes, entry_content, flush, path_check,
    path_is_magic_phar, readonly,
};
use crate::builtins::streams::{Opened, StreamContents};
use crate::builtins::{fs, this_obj};
use crate::resource::StreamData;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// A `phar://alias.phar/internal/file` URL split into its archive and entry.
pub struct PhpUrl {
    pub arch: Vec<u8>,
    pub path: Vec<u8>,
}

/// `phar_parse_url` (stream.c:62). `mode` decides the create/readonly check;
/// `quiet` suppresses the logged errors the stat path asks for.
pub fn parse_url(vm: &mut Vm, url: &[u8], mode: &[u8], quiet: bool) -> Result<PhpUrl, String> {
    super::set_require_hash(vm.ini_on(b"phar.require_hash"));
    if mode.first() == Some(&b'a') {
        return Err("phar error: open mode append not supported".into());
    }
    let for_create = if mode.first() == Some(&b'w') { 2 } else { 0 };
    vm.ext.phar.cwd = vm.cwd.as_bytes().to_vec();
    let split = super::split_fname(&vm.ext.phar, url, 2, for_create);
    let Some((arch, entry)) = split else {
        // stream.c:75-82 mirrors phar_split_fname's failure side effects:
        // `arch` is only restored when detect left `ext_str` NULL (`!pos` /
        // cleared-before-retry), which our ExtInfo represents as the zero
        // sentinel. Absolute paths that tried a real extension keep
        // ext_start/ext_len and must say "invalid url".
        let rest = url
            .strip_prefix(b"phar://")
            .or_else(|| url.strip_prefix(b"PHAR://"))
            .unwrap_or(url);
        let info = super::detect_ext(&vm.ext.phar, rest, 2, for_create, false);
        if info.ext_start == 0 && info.ext_len == 0 {
            return Err(format!(
                "phar error: no directory in \"{}\", must have at least phar://{}/ for root directory (always use full path to a new phar)",
                String::from_utf8_lossy(url),
                String::from_utf8_lossy(rest)
            ));
        }
        return Err(format!(
            "phar error: invalid url or non-existent phar \"{}\"",
            String::from_utf8_lossy(url)
        ));
    };
    if (for_create == 2 || (mode.first() == Some(&b'r') && mode.get(1) == Some(&b'+')))
        && readonly(vm)
    {
        let existing = vm.ext.phar.get(&arch);
        let is_data = existing.as_ref().is_some_and(|a| a.borrow().is_data);
        if !is_data {
            return Err(
                "phar error: write operations disabled by the php.ini setting phar.readonly".into(),
            );
        }
    }
    let _ = quiet;
    Ok(PhpUrl { arch, path: entry })
}

/// The archive for a URL host, opening it from disk when it is not cached yet.
pub fn archive_for(vm: &mut Vm, arch: &[u8]) -> Result<Rc<RefCell<Archive>>, String> {
    vm.ext.phar.cwd = vm.cwd.as_bytes().to_vec();
    // Always go through `open_from_filename` so a cached stubless tar/zip
    // opened as Phar still fails under phar.readonly (phar.c:596).
    super::open_from_filename(vm, arch, None)
}

fn archive_for_write(vm: &mut Vm, arch: &[u8]) -> Result<Rc<RefCell<Archive>>, String> {
    if let Some(archive) = vm.ext.phar.get(arch) {
        return Ok(archive);
    }
    let absolute = fs::abs_path(vm, arch);
    if fs::check_open_basedir(vm, &absolute) || !crate::sandbox::check_fs(vm, &absolute, true) {
        return Err("Operation not permitted".to_owned());
    }
    super::open_or_create(vm, &absolute, None, false, true)
}

pub(super) fn mount_access(vm: &mut Vm, path: &[u8], warn: bool) -> bool {
    !fs::check_open_basedir_ex(vm, path, warn) && crate::sandbox::check_fs(vm, path, false)
}

fn mounted_file(path: &[u8]) -> std::io::Result<std::fs::File> {
    let file = crate::builtins::streams::open_flags(
        path,
        (libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC) as u32,
    )?;
    let metadata = file.metadata()?;
    if metadata.is_dir() {
        return Err(std::io::Error::from_raw_os_error(libc::EISDIR));
    }
    if !metadata.is_file() {
        return Err(std::io::Error::from_raw_os_error(libc::EINVAL));
    }
    Ok(file)
}

pub(super) fn open_mount(vm: &mut Vm, target: &MountTarget) -> std::io::Result<StreamData> {
    let os_error = std::io::Error::from_raw_os_error;
    match target {
        MountTarget::Local(path) => {
            if !mount_access(vm, path, true) {
                return Err(os_error(libc::EPERM));
            }
            mounted_file(path).map(StreamData::File)
        }
        MountTarget::Archive { path, entry } => {
            if !mount_access(vm, path, true) {
                return Err(os_error(libc::EPERM));
            }
            let a = vm
                .ext
                .phar
                .get(path)
                .ok_or_else(|| os_error(libc::ENOENT))?;
            let ar = a.borrow();
            if path_is_magic_phar(entry) {
                return Err(os_error(libc::ENOENT));
            }
            let e = match ar.find(entry) {
                Some(e) if !e.is_dir => e,
                Some(_) => return Err(os_error(libc::EISDIR)),
                None if entry.is_empty() || ar.virtual_dirs.contains(entry) => {
                    return Err(os_error(libc::EISDIR));
                }
                None => return Err(os_error(libc::ENOENT)),
            };
            let raw = vm
                .ext
                .phar
                .stream_image(&ar)
                .map_err(std::io::Error::other)?;
            let buf = entry_content(&raw, e, &ar.fname).map_err(std::io::Error::other)?;
            Ok(StreamData::Memory {
                buf,
                pos: 0,
                smax: usize::MAX,
                spill: None,
            })
        }
    }
}

/// The source for a plain-path include of an executable Phar, matching
/// `phar_compile_file`: ZIP/TAR stubs, or a whole-file gzip/bz2 wrapper.
pub(crate) fn embedded_stub(vm: &mut Vm, fname: &[u8], image: &[u8]) -> Option<Vec<u8>> {
    if !fname.windows(5).any(|part| part == b".phar")
        || !crate::builtins::streams::wrapper_available(vm, "phar")
    {
        return None;
    }
    let wrapped = image.starts_with(&[0x1f, 0x8b, 0x08]) || image.starts_with(b"BZh");
    let looks_zip = image.starts_with(b"PK\x03\x04");
    let looks_tar = image.len() >= 512 && super::tar::is_tar(image, fname);
    // Uncompressed classic phars compile as ordinary source; only ZIP/TAR
    // containers and whole-file compression need a rewritten handle. Still
    // register a classic phar's archive/alias when its stub is executed
    // directly (phar_compile_file, issue0115.phpt).
    if !wrapped && !looks_zip && !looks_tar {
        if image
            .windows(15)
            .any(|w| w.eq_ignore_ascii_case(b"__HALT_COMPILER"))
        {
            let _ = archive_for(vm, fname);
        }
        return None;
    }
    let archive = archive_for(vm, fname).ok()?;
    let (is_zip, is_tar, compression, stub, arch_fname) = {
        let ar = archive.borrow();
        (
            ar.is_zip,
            ar.is_tar,
            ar.compression,
            ar.find(b".phar/stub.php").cloned(),
            ar.fname.clone(),
        )
    };
    if is_zip || is_tar {
        // zip/tar (including .phar.tar.gz): compile `.phar/stub.php`. A
        // `.phar.zip` that is not an executable phar has no stub — Zend still
        // attempts the open (warning) then falls through to the raw bytes.
        let Some(stub) = stub else {
            // Zend's `phar_compile_file` opens `phar://…/.phar/stub.php` with
            // REPORT_ERRORS; a data zip/tar yields this exact caption, then
            // falls through to compiling the raw on-disk bytes.
            let url = format!(
                "phar://{}/.phar/stub.php",
                String::from_utf8_lossy(&arch_fname)
            );
            let origin = format!("include({url})");
            let why = format!(
                "Failed to open stream: '{}' is not a phar archive. Use PharData::__construct() for a standard zip or tar archive",
                String::from_utf8_lossy(&arch_fname)
            );
            let (f, l) = vm.current_location();
            vm.docref_error_at(crate::vm::E::WARNING, &origin, why.as_bytes(), f, l);
            return None;
        };
        let raw = vm.ext.phar.stream_image(&archive.borrow()).ok()?;
        entry_content(&raw, &stub, &arch_fname).ok()
    } else if compression != 0 {
        // classic phar under gzip/bz2: compile the decompressed image so
        // `__HALT_COMPILER()` stops at the manifest, as Zend's stream reader
        // does with the temporary uncompressed fp
        vm.ext
            .phar
            .stream_image(&archive.borrow())
            .ok()
            .map(|rc| (*rc).clone())
    } else {
        None
    }
}

/// Embed path bytes as latin1 code units in a String so format! can include
/// them; pair with `warn_open` which re-encodes those units as raw bytes.
fn msg_bytes(b: &[u8]) -> String {
    b.iter().map(|&c| char::from(c)).collect()
}

fn latin1_to_bytes(s: &str) -> Vec<u8> {
    s.chars()
        .map(|c| {
            let u = c as u32;
            if u <= 0xFF { u as u8 } else { b'?' }
        })
        .collect()
}

fn warn_open(vm: &mut Vm, fname: &str, url: &[u8], message: &str) {
    let mut msg = Vec::with_capacity(fname.len() + url.len() + message.len() + 32);
    msg.extend_from_slice(fname.as_bytes());
    msg.push(b'(');
    msg.extend_from_slice(url);
    msg.extend_from_slice(b"): Failed to open stream: ");
    msg.extend_from_slice(&latin1_to_bytes(message));
    vm.error_bytes(crate::vm::errors::E::WARNING, &msg);
}

/// `phar_get_entry_data`: resolve the archive and check the entry's open mode.
fn get_entry(
    vm: &mut Vm,
    arch: &[u8],
    path: &[u8],
    for_write: bool,
    create: bool,
) -> Result<(Rc<RefCell<Archive>>, bool), String> {
    let shown = msg_bytes(path);
    let archive_name = msg_bytes(arch);
    let a = if for_write {
        archive_for_write(vm, arch)?
    } else {
        archive_for(vm, arch)?
    };
    // Truncate at `?` (pcr_use_query) before lookup/create.
    let path = match super::checked_path(path) {
        Ok(p) => p,
        Err(reason) => {
            return Err(format!(
                "phar error: invalid path \"{shown}\" contains {reason}"
            ));
        }
    };
    let name = msg_bytes(path);
    {
        let ar = a.borrow();
        if for_write && readonly(vm) && !ar.is_data {
            return Err(format!(
                "phar error: file \"{name}\" in phar \"{archive_name}\" cannot be opened for writing, disabled by ini setting"
            ));
        }
        if path.is_empty() {
            return Err(format!(
                "phar error: file \"\" in phar \"{archive_name}\" must not be empty"
            ));
        }
        if path_is_magic_phar(path) {
            return Err(
                "phar error: cannot directly access magic \".phar\" directory or files within it"
                    .into(),
            );
        }
        if for_write
            && ar
                .open_entries
                .get(path)
                .is_some_and(|handles| handles.strong_count() > 0)
        {
            return Err(format!(
                "phar error: file \"{name}\" in phar \"{archive_name}\" cannot be opened for writing, readable file pointers are open"
            ));
        }
        match ar.find(path) {
            Some(entry) if entry.is_dir => {
                return Err(format!("phar error: path \"{name}\" is a directory"));
            }
            Some(entry)
                if !for_write && entry.link.is_some() && ar.link_source(entry).is_none() =>
            {
                // Broken tar symlink: phar_get_entry_data returns NULL (bug69720).
                return Err(format!(
                    "phar error: \"{name}\" is not a file in phar \"{archive_name}\""
                ));
            }
            Some(entry) if !for_write && entry.is_modified => {
                return Err(format!(
                    "phar error: file \"{name}\" in phar \"{archive_name}\" cannot be opened for reading, writable file pointers are open"
                ));
            }
            Some(_) => {}
            None if create && !ar.virtual_dirs.contains(path) => {
                return Ok((a.clone(), true));
            }
            None if for_write && !create && !ar.virtual_dirs.contains(path) => {
                return Err(format!(
                    "phar error: file \"{name}\" could not be created in phar \"{archive_name}\""
                ));
            }
            None => {
                return Err(format!(
                    "phar error: \"{name}\" is not a file in phar \"{archive_name}\""
                ));
            }
        }
    }
    Ok((a, false))
}

/// `phar_wrapper_open_url` (stream.c:161).
pub fn open(
    vm: &mut Vm,
    url: &[u8],
    mode: &[u8],
    readable: bool,
    writable: bool,
    fname: &str,
    context: Option<&Zval>,
) -> Option<Opened> {
    open_ex(vm, url, mode, readable, writable, fname, context, false)
}

/// Same as [`open`], with `STREAM_OPEN_FOR_INCLUDE` when `for_include` is set.
#[allow(
    clippy::too_many_arguments,
    reason = "The stream opener mirrors the Phar wrapper operation"
)]
pub fn open_ex(
    vm: &mut Vm,
    url: &[u8],
    mode: &[u8],
    readable: bool,
    writable: bool,
    fname: &str,
    context: Option<&Zval>,
    for_include: bool,
) -> Option<Opened> {
    let parsed = match parse_url(vm, url, mode, false) {
        Ok(p) => p,
        Err(e) => {
            vm.warn(format!(
                "{fname}({}): Failed to open stream: {e}",
                String::from_utf8_lossy(url)
            ));
            return None;
        }
    };
    let is_write =
        mode.first() == Some(&b'w') || (mode.first() == Some(&b'r') && mode.get(1) == Some(&b'+'));
    let path = parsed
        .path
        .strip_prefix(b"/")
        .unwrap_or(&parsed.path)
        .to_vec();
    let mounted = if vm.ext.phar.has_mounts() {
        vm.ext
            .phar
            .get(&parsed.arch)
            .and_then(|a| a.borrow().mounted_target(&path))
    } else {
        None
    };
    if let Some(target) = mounted {
        let reason = if writable {
            "mounted entries are read-only".to_owned()
        } else {
            match open_mount(vm, &target) {
                Ok(data) => {
                    let mut stream = Opened::new(data, Some("phar"), "phar stream", mode);
                    stream.read_only = true;
                    return Some(stream);
                }
                Err(err) if err.raw_os_error() == Some(libc::EISDIR) => {
                    format!(
                        "phar error: path \"{}\" is a directory",
                        String::from_utf8_lossy(&path)
                    )
                }
                Err(err) if err.raw_os_error() == Some(libc::EPERM) => {
                    "Operation not permitted".to_owned()
                }
                Err(_) => return missing_file(vm, fname, url, &path, &parsed.arch),
            }
        };
        if vm.exception.is_none() {
            vm.warn(format!(
                "{fname}({}): Failed to open stream: {reason}",
                String::from_utf8_lossy(url)
            ));
        }
        return None;
    }
    // stream.c:236 — an empty path only yields the stub under
    // STREAM_OPEN_FOR_INCLUDE; ordinary fopen(phar://archive) fails.
    if !is_write && path.is_empty() && readable && for_include {
        let a = match archive_for(vm, &parsed.arch) {
            Ok(a) => a,
            Err(e) => {
                vm.warn(format!(
                    "{fname}({}): Failed to open stream: {e}",
                    String::from_utf8_lossy(url)
                ));
                return None;
            }
        };
        let image = vm.ext.phar.stream_image(&a.borrow());
        let raw = match image {
            Ok(raw) => raw,
            Err(message) => {
                vm.warn(format!(
                    "{fname}({}): Failed to open stream: {message}",
                    String::from_utf8_lossy(url)
                ));
                return None;
            }
        };
        // tar/zip stubs live in `.phar/stub.php`; classic phars use the
        // bytes before `__HALT_COMPILER()` (stream.c:244-283).
        let stub = if a.borrow().is_tar || a.borrow().is_zip {
            let Some(entry) = a.borrow().find(b".phar/stub.php").cloned() else {
                vm.warn(format!(
                    "{fname}({}): Failed to open stream: file {} is not a valid phar archive",
                    String::from_utf8_lossy(url),
                    String::from_utf8_lossy(&parsed.arch)
                ));
                return None;
            };
            match entry_content(&raw, &entry, &a.borrow().fname) {
                Ok(bytes) => bytes,
                Err(message) => {
                    vm.warn(format!(
                        "{fname}({}): Failed to open stream: {message}",
                        String::from_utf8_lossy(url)
                    ));
                    return None;
                }
            }
        } else {
            let halt = a.borrow().halt_offset as usize;
            raw[..halt.min(raw.len())].to_vec()
        };
        let mut o = Opened::new(
            StreamData::Memory {
                buf: stub,
                pos: 0,
                smax: usize::MAX,
                spill: None,
            },
            Some("phar"),
            "phar stream",
            b"rb",
        );
        o.read_only = true;
        return Some(o);
    }
    let truncate = mode.first() == Some(&b'w');
    // Strip a query (`?…`) so writes create `a.php`, not `a.php?` (create_path_error).
    let path = match super::checked_path(&path) {
        Ok(p) => p.to_vec(),
        Err(reason) => {
            warn_open(
                vm,
                fname,
                url,
                &format!(
                    "phar error: invalid path \"{}\" contains {reason}",
                    msg_bytes(&path)
                ),
            );
            return None;
        }
    };
    let (a, new_entry) = match get_entry(vm, &parsed.arch, &path, is_write, truncate) {
        Ok(entry) => entry,
        Err(message) => {
            warn_open(vm, fname, url, &message);
            return None;
        }
    };
    let name = path;
    // A late '+' leaves PHAR's URL opener on the read path. The native
    // stream can still update a live, writable archive image in this case.
    let buffered_update = !is_write && writable && mode.first() == Some(&b'r') && {
        let archive = a.borrow();
        archive.is_modified && (!readonly(vm) || archive.is_data)
    };
    if !is_write {
        a.borrow_mut().open_backing_stream(vm, None);
    }
    // read the entry up front: the whole archive image is the source
    let image = vm.ext.phar.stream_image(&a.borrow());
    let raw = match image {
        Ok(raw) => raw,
        Err(message) => {
            vm.warn(format!(
                "{fname}({}): Failed to open stream: {message}",
                String::from_utf8_lossy(url)
            ));
            return None;
        }
    };
    let mut decoded = if truncate {
        None
    } else {
        let validation = {
            let archive = a.borrow();
            archive.find(&name).map(|entry| {
                // Reads follow link chains (`phar_stream_read` /
                // `phar_get_link_source`); writes keep the named entry.
                let source = if is_write {
                    entry
                } else {
                    archive.content_entry(entry)
                };
                entry_bytes(&raw, source, &archive.fname).map(|bytes| match bytes {
                    bytes if is_write => Some((EntryImage::new(source), bytes.into_owned())),
                    Cow::Owned(bytes) => Some((EntryImage::new(source), bytes)),
                    Cow::Borrowed(_) => None,
                })
            })
        };
        match validation {
            Some(Ok(decoded)) => decoded,
            Some(Err(message)) => {
                vm.warn(format!(
                    "{fname}({}): Failed to open stream: {message}",
                    String::from_utf8_lossy(url)
                ));
                return None;
            }
            None => return missing_file(vm, fname, url, &name, &parsed.arch),
        }
    };
    if !is_write && let Some(entry) = a.borrow_mut().find_mut(&name) {
        entry.is_crc_checked = true;
    }
    let lease = {
        let mut archive = a.borrow_mut();
        if let Some(lease) = archive
            .open_entries
            .get(&name)
            .and_then(std::rc::Weak::upgrade)
        {
            lease
        } else {
            let lease = Rc::new(());
            archive
                .open_entries
                .insert(name.clone(), Rc::downgrade(&lease));
            lease
        }
    };
    let (compression, metadata) = if let Some(context) = context.filter(|_| is_write) {
        use crate::builtins::context::get_option_deref;
        let compression = match get_option_deref(context, "phar", "compress") {
            Some(Zval::Long(flags))
                if flags & !i64::from(super::PHAR_ENT_COMPRESSION_MASK) == 0 =>
            {
                Some(flags as u32)
            }
            _ => None,
        };
        let metadata = match get_option_deref(context, "phar", "metadata") {
            Some(value) => Some(crate::builtins::serialize::serialize_value(vm, &value)?),
            None => None,
        };
        (compression, metadata)
    } else {
        (None, None)
    };
    if is_write {
        let mut archive = a.borrow_mut();
        if new_entry {
            archive.add_virtual_dirs(&name);
            archive.manifest.push(Entry {
                filename: name.clone(),
                timestamp: now(),
                flags: super::PHAR_ENT_PERM_DEF_FILE,
                ..Entry::default()
            });
        }
        let entry = archive.find_mut(&name)?;
        if truncate {
            store_entry(entry, Vec::new());
            entry.flags = super::PHAR_ENT_PERM_DEF_FILE;
            entry.offset = 0;
        } else if let Some((_, content)) = decoded.take() {
            store_entry(entry, content);
        }
        if let Some(flags) = compression
            && entry.uncompressed_filesize == 0
            && entry.compressed_filesize == 0
        {
            entry.flags = (entry.flags & !super::PHAR_ENT_COMPRESSION_MASK) | flags;
        }
        if metadata.is_some() {
            entry.metadata = metadata;
        }
        entry.link = None;
        entry.is_modified = true;
        archive.is_modified = true;
        archive.is_writeable = true;
    }
    let stream = super::stream::PharStream {
        archive: a.clone(),
        raw,
        decoded,
        name,
        pos: 0,
        dirty: is_write,
        writable: (is_write || buffered_update) && writable,
        lease,
    };
    let mut o = Opened::new(
        StreamData::Phar(Box::new(stream)),
        Some("phar"),
        "phar stream",
        mode,
    );
    o.read_only = !(is_write || buffered_update) || !writable;
    o.context = context.cloned();
    Some(o)
}

fn missing_file(
    vm: &mut Vm,
    fname: &str,
    url: &[u8],
    path: &[u8],
    archive: &[u8],
) -> Option<Opened> {
    vm.warn(format!(
        "{fname}({}): Failed to open stream: phar error: \"{}\" is not a file in phar \"{}\"",
        String::from_utf8_lossy(url),
        String::from_utf8_lossy(path),
        String::from_utf8_lossy(archive)
    ));
    None
}

/// The metadata used to validate and decompress an entry in an archive image.
#[derive(PartialEq, Eq)]
struct EntryImage {
    offset: u64,
    compressed_size: u32,
    uncompressed_size: u32,
    compression: u32,
    crc32: u32,
}

impl EntryImage {
    fn new(entry: &Entry) -> Self {
        Self {
            offset: entry.offset,
            compressed_size: entry.compressed_filesize,
            uncompressed_size: entry.uncompressed_filesize,
            compression: entry.compression(),
            crc32: entry.crc32,
        }
    }
}

/// A stream over one phar entry (`php_stream_ops phar_ops`).
pub struct PharStream {
    pub archive: Rc<RefCell<Archive>>,
    /// the archive image the entry was read from
    pub raw: Rc<Vec<u8>>,
    decoded: Option<(EntryImage, Vec<u8>)>,
    pub name: Vec<u8>,
    pub pos: usize,
    pub dirty: bool,
    pub writable: bool,
    lease: Rc<()>,
}

impl Drop for PharStream {
    fn drop(&mut self) {
        if Rc::strong_count(&self.lease) == 1
            && let Ok(mut archive) = self.archive.try_borrow_mut()
        {
            archive.open_entries.remove(&self.name);
        }
        super::release_backing_stream(&self.archive);
    }
}

impl PharStream {
    fn bytes<'a>(&'a self, archive: &'a Archive) -> Cow<'a, [u8]> {
        let Some(found) = archive.find(&self.name) else {
            return Cow::Borrowed(&[]);
        };
        // `phar_stream_read` resolves symlink/hardlink targets before reading.
        let entry = archive.content_entry(found);
        // A modified or deleted entry must still be resolved through the
        // current manifest. Only reuse data decoded from this raw image.
        if entry.content.is_none()
            && !entry.is_dir
            && let Some((image, bytes)) = &self.decoded
            && *image == EntryImage::new(entry)
        {
            return Cow::Borrowed(bytes);
        }
        entry_bytes(&self.raw, entry, &archive.fname).unwrap_or_default()
    }

    /// Take the contents of a freshly opened, unfiltered stream. The caller
    /// has already validated the entry and will immediately drop the stream.
    pub(crate) fn take_contents(&mut self) -> StreamContents {
        if let Some((_, bytes)) = self.decoded.take() {
            return StreamContents::Owned(bytes);
        }
        let archive = self.archive.borrow();
        if let Some(found) = archive.find(&self.name) {
            let entry = archive.content_entry(found);
            if entry.content.is_none() && !entry.is_dir && entry.compression() == 0 {
                let start = entry.offset as usize;
                let end = start + entry.uncompressed_filesize as usize;
                if end <= self.raw.len() {
                    return StreamContents::Archive(self.raw.clone(), start..end);
                }
            }
        }
        StreamContents::Owned(self.bytes(&archive).into_owned())
    }

    pub fn read_into(&mut self, out: &mut [u8]) -> Option<(usize, bool)> {
        let archive = self.archive.borrow();
        archive.find(&self.name)?;
        let all = self.bytes(&archive);
        let start = self.pos.min(all.len());
        let count = out.len().min(all.len() - start);
        let end = start + count;
        out[..count].copy_from_slice(&all[start..end]);
        let at_end = end == all.len();
        drop(all);
        self.pos = end;
        Some((count, at_end))
    }

    pub fn write(&mut self, data: &[u8]) -> Option<usize> {
        // phar_stream_write (stream.c:443) does not refuse an "r"-mode handle;
        // PharFileInfo::openFile() defaults to "r" and still accepts fwrite
        // (gh19038.phpt).
        let mut archive = self.archive.borrow_mut();
        let mut bytes = self.bytes(&archive).into_owned();
        let end = self.pos.checked_add(data.len())?;
        bytes.resize(bytes.len().max(end), 0);
        bytes[self.pos..end].copy_from_slice(data);
        let entry = archive.find_mut(&self.name)?;
        store_entry(entry, bytes);
        self.pos = end;
        self.dirty = true;
        self.writable = true;
        archive.is_modified = true;
        Some(data.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn len(&self) -> usize {
        self.bytes(&self.archive.borrow()).len()
    }

    pub fn seek(&mut self, offset: i64, whence: i64) -> Option<i64> {
        let len = self.len() as i64;
        let base = match whence {
            0 => 0,
            1 => self.pos as i64,
            2 => len,
            _ => return None,
        };
        let target = base.wrapping_add(offset);
        if !(0..=len).contains(&target) {
            return None;
        }
        self.pos = target as usize;
        Some(target)
    }

    /// `phar_stream_flush`: write the archive back when something changed.
    pub fn flush(&mut self, vm: &mut Vm) {
        if !self.dirty {
            return;
        }
        if let Some(entry) = self.archive.borrow_mut().find_mut(&self.name) {
            entry.timestamp = now();
        }
        if let Err(e) = flush(vm, &self.archive) {
            vm.warn(e);
            return;
        }
        let image = vm.ext.phar.stream_image(&self.archive.borrow());
        match image {
            Ok(image) => {
                self.raw = image;
                self.decoded = None;
                self.dirty = false;
            }
            Err(message) => vm.warn(message),
        }
    }
}

fn store_entry(entry: &mut Entry, content: Vec<u8>) {
    let size = content.len() as u32;
    entry.uncompressed_filesize = size;
    entry.compressed_filesize = size;
    entry.crc32 = crc32fast::hash(&content);
    entry.is_crc_checked = true;
    entry.is_modified = true;
    entry.content = Some(content);
}

fn now() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0)
}

// ---- url_stat ----------------------------------------------------------------------------

/// The stat array `phar_dostat` fills (stream.c:487).
pub struct PharStat {
    pub mode: i64,
    pub size: i64,
    pub mtime: i64,
    pub ino: i64,
}

/// `phar_dostat` for an archive-level (directory) stat.
fn dirstat(a: &Archive) -> PharStat {
    let mtime = a.max_timestamp as i64;
    let mut mode = 0o777 | 0o040000;
    if !a.is_writeable {
        mode = (mode & 0o555) | (mode & !0o777);
    }
    PharStat {
        mode,
        size: 0,
        mtime,
        ino: 0,
    }
}

fn entrystat(a: &Archive, e: &super::Entry) -> PharStat {
    let mut mode = (e.flags & PHAR_ENT_PERM_MASK) as i64;
    mode |= if e.is_dir { 0o040000 } else { 0o100000 };
    if !a.is_writeable {
        mode = (mode & 0o555) | (mode & !0o777);
    }
    PharStat {
        mode,
        size: if e.is_dir {
            0
        } else {
            e.uncompressed_filesize as i64
        },
        mtime: e.timestamp as i64,
        ino: e.inode as i64,
    }
}

/// `phar_wrapper_stat`: the URL stat `fs.rs` and `include` ask for.
pub fn stat_url(vm: &mut Vm, url: &[u8]) -> Option<PharStat> {
    let parsed = parse_url(vm, url, b"r", true).ok()?;
    let a = archive_for(vm, &parsed.arch).ok()?;
    let internal = parsed.path.strip_prefix(b"/").unwrap_or(&parsed.path);
    if internal.is_empty() {
        let st = dirstat(&a.borrow());
        return Some(st);
    }
    let ar = a.borrow();
    // Deleted entries kept alive by PharFileInfo still answer url_stat (gh17808).
    if let Some(stat) = ar.find_any(internal).map(|e| entrystat(&ar, e)) {
        return Some(stat);
    }
    if !ar.mounts.contains_key(internal) && ar.virtual_dirs.contains(internal) {
        return Some(dirstat(&ar));
    }
    let target = ar.mounted_target(internal)?;
    let writable = ar.is_writeable;
    drop(ar);
    mounted_stat(vm, &target, writable, false)
}

pub(super) fn mounted_stat(
    vm: &mut Vm,
    target: &MountTarget,
    writable: bool,
    warn: bool,
) -> Option<PharStat> {
    let (kind, permissions, size) = match target {
        MountTarget::Local(path) => {
            if !mount_access(vm, path, warn) {
                return None;
            }
            let metadata = std::fs::metadata(fs::os_path(path)).ok()?;
            if metadata.is_dir() {
                (0o040000, crate::platform::metadata_mode(&metadata), 0)
            } else if metadata.is_file() {
                (
                    0o100000,
                    crate::platform::metadata_mode(&metadata),
                    metadata.len() as i64,
                )
            } else {
                return None;
            }
        }
        MountTarget::Archive { path, entry } => {
            if path_is_magic_phar(entry) || !mount_access(vm, path, warn) {
                return None;
            }
            let archive = vm.ext.phar.get(path)?;
            let ar = archive.borrow();
            match ar.find(entry) {
                Some(e) if e.is_dir => (0o040000, e.flags, 0),
                Some(e) => (0o100000, e.flags, i64::from(e.uncompressed_filesize)),
                None if entry.is_empty() || ar.virtual_dirs.contains(entry) => (0o040000, 0o777, 0),
                None => return None,
            }
        }
    };
    let mask = if writable { 0o777 } else { 0o555 };
    Some(PharStat {
        mode: kind | i64::from(permissions & mask),
        size,
        mtime: 0,
        ino: 0,
    })
}

/// `stat` on a URL as a `StatBuf`, for `fs::do_stat`.
pub fn stat_buf(vm: &mut Vm, url: &[u8]) -> Option<fs::StatBuf> {
    let st = stat_url(vm, url)?;
    Some(to_stat_buf(st))
}

fn to_stat_buf(st: PharStat) -> fs::StatBuf {
    fs::StatBuf {
        dev: 0xc,
        ino: st.ino,
        mode: st.mode,
        nlink: 1,
        uid: 0,
        gid: 0,
        rdev: -1,
        size: st.size,
        atime: st.mtime,
        mtime: st.mtime,
        ctime: st.mtime,
        blksize: -1,
        blocks: -1,
    }
}

/// `phar_make_dirstream`: the entries directly under `dir`.
pub fn read_dir(vm: &mut Vm, url: &[u8]) -> Option<Vec<Vec<u8>>> {
    open_dir(vm, url).ok()
}

pub(crate) fn open_dir(vm: &mut Vm, url: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    let shown = String::from_utf8_lossy(url);
    let parsed = match parse_url(vm, url, b"r", false) {
        Ok(p) => p,
        Err(e) => {
            // dirstream.c:258 always appends the unknown-url line after the
            // parse/open failure detail (phar.c:601's nostub message included).
            let detail = if e.is_empty() {
                let host = url.get(7..).unwrap_or_default();
                let ext = super::detect_ext(&vm.ext.phar, host, 2, 0, false);
                if ext.ext_start == 0 && ext.ext_len == 0 {
                    format!(
                        "phar error: no directory in \"{shown}\", must have at least phar://{}/ for root directory (always use full path to a new phar)",
                        String::from_utf8_lossy(host)
                    )
                } else {
                    format!("phar error: invalid url or non-existent phar \"{shown}\"")
                }
            } else {
                e
            };
            return Err(format!("{detail}\nphar url \"{shown}\" is unknown"));
        }
    };
    let a = match archive_for(vm, &parsed.arch) {
        Ok(a) => a,
        Err(e) => {
            return Err(format!("{e}\nphar url \"{shown}\" is unknown"));
        }
    };
    read_dir_entries(vm, &a, parsed.path).ok_or_else(|| "operation failed".to_owned())
}

fn read_dir_entries(vm: &mut Vm, a: &Rc<RefCell<Archive>>, path: Vec<u8>) -> Option<Vec<Vec<u8>>> {
    let internal = path.strip_prefix(b"/").unwrap_or(&path);
    if internal.is_empty() {
        return Some(lists_of(&a.borrow(), b"", true));
    }
    let target = a.borrow().mounted_target(internal);
    if let Some(target) = target {
        return match target {
            MountTarget::Local(path) => mount_access(vm, &path, true)
                .then(|| fs::dir_entries(vm, &path).ok())
                .flatten(),
            MountTarget::Archive { path, mut entry } => {
                if path_is_magic_phar(&entry) || !mount_access(vm, &path, true) {
                    return None;
                }
                let source = vm.ext.phar.get(&path)?;
                let ar = source.borrow();
                if ar.find(&entry).map_or_else(
                    || entry.is_empty() || ar.virtual_dirs.contains(&entry),
                    |e| e.is_dir,
                ) {
                    if !entry.is_empty() {
                        entry.push(b'/');
                    }
                    Some(lists_of(&ar, &entry, false))
                } else {
                    None
                }
            }
        };
    }
    let ar = a.borrow();
    if let Some(e) = ar.find(internal)
        && !e.is_dir
    {
        return None;
    }
    let mut buf = internal.to_vec();
    if !buf.is_empty() {
        buf.push(b'/');
    }
    let has_children = ar
        .live_entries()
        .any(|e| e.filename.starts_with(&buf) || (e.is_dir && e.filename == internal));
    if !has_children
        && !ar.virtual_dirs.contains(internal)
        && !ar.mounts.keys().any(|name| name.starts_with(&buf))
    {
        return None;
    }
    Some(lists_of(&ar, &buf, true))
}

/// `phar_make_dirstream`'s body: sorted names. Phar's dirstream has no `.` or
/// `..` entries, not even for a subdirectory.
fn lists_of(a: &Archive, prefix: &[u8], include_mounts: bool) -> Vec<Vec<u8>> {
    let mut names: Vec<Vec<u8>> = Vec::new();
    let entries = a.live_entries().map(|entry| &entry.filename);
    let mounts = a.mounts.keys().filter(|_| include_mounts);
    for path in entries.chain(mounts) {
        if path_is_magic_phar(path) || !path.starts_with(prefix) || path.len() == prefix.len() {
            continue;
        }
        let rest = &path[prefix.len()..];
        let name = match rest.iter().position(|&c| c == b'/') {
            Some(i) => &rest[..i],
            None => rest,
        };
        if !names.iter().any(|n| n == name) {
            names.push(name.to_vec());
        }
    }
    names.sort();
    names
}

// ---- write operations --------------------------------------------------------------------

/// `phar_wrapper_unlink`.
///
/// Returns one or more warning payloads (without the `unlink(): ` prefix).
/// Zend's `phar_parse_url` opens the archive for read modes; a parse/open
/// failure is logged and then followed by `phar error: unlink failed`
/// (stream.c:671-674).
pub fn unlink(vm: &mut Vm, url: &[u8]) -> Result<(), Vec<String>> {
    let parsed = match parse_url(vm, url, b"rb", false) {
        Ok(parsed) => parsed,
        Err(message) => {
            return Err(vec![message, "phar error: unlink failed".into()]);
        }
    };
    let path = parsed
        .path
        .strip_prefix(b"/")
        .unwrap_or(&parsed.path)
        .to_vec();
    // `phar_parse_url` opens the archive before returning; mirror that so a
    // corrupt image yields the open error plus `unlink failed`.
    let a = match archive_for(vm, &parsed.arch) {
        Ok(archive) => archive,
        Err(message) => {
            return Err(vec![message, "phar error: unlink failed".into()]);
        }
    };
    if readonly(vm) && !a.borrow().is_data {
        return Err(vec![
            "phar error: write operations disabled by the php.ini setting phar.readonly".into(),
        ]);
    }
    {
        let mut ar = a.borrow_mut();
        let Some(idx) = ar
            .manifest
            .iter()
            .position(|e| !e.is_deleted && e.filename == path)
        else {
            return Err(vec![format!(
                "unlink of \"{}\" failed, file does not exist",
                String::from_utf8_lossy(url)
            )]);
        };
        if ar
            .open_entries
            .get(&path)
            .is_some_and(|handles| handles.strong_count() > 0)
        {
            return Err(vec![format!(
                "phar error: \"{}\" in phar \"{}\", has open file pointers, cannot unlink",
                String::from_utf8_lossy(&path),
                String::from_utf8_lossy(&parsed.arch),
            )]);
        }
        ar.manifest[idx].is_deleted = true;
        ar.is_modified = true;
    }
    flush(vm, &a).map_err(|message| vec![message])
}

/// `phar_wrapper_mkdir`.
pub fn mkdir(vm: &mut Vm, url: &[u8]) -> Result<(), String> {
    vm.ext.phar.cwd = vm.cwd.as_bytes().to_vec();
    let Some((arch, _)) = super::split_fname(&vm.ext.phar, url, 2, 2) else {
        return Err(format!(
            "phar error: cannot create directory \"{}\", no phar archive specified",
            String::from_utf8_lossy(url)
        ));
    };
    if readonly(vm)
        && !vm
            .ext
            .phar
            .get(&arch)
            .is_some_and(|archive| archive.borrow().is_data)
    {
        return Err(format!(
            "phar error: cannot create directory \"{}\", write operations disabled",
            String::from_utf8_lossy(url)
        ));
    }
    let existing = archive_for(vm, &arch).ok();
    let parsed = parse_url(vm, url, b"w", false)?;
    if existing
        .as_ref()
        .is_some_and(|archive| archive.borrow().is_data)
    {
        return Err(format!(
            "Cannot create phar '{}', file extension (or combination) not recognised or the directory does not exist",
            String::from_utf8_lossy(&parsed.arch)
        ));
    }
    let path = parsed.path.strip_prefix(b"/").unwrap_or(&parsed.path);
    let name = String::from_utf8_lossy(path);
    let arch = String::from_utf8_lossy(&parsed.arch);
    let error = |reason: &str| {
        format!("phar error: cannot create directory \"{name}\" in phar \"{arch}\", {reason}")
    };
    if path.is_empty() {
        return Err(error("phar error: invalid path \"\" must not be empty"));
    }
    if path_is_magic_phar(path) {
        return Err(error(
            "phar error: cannot directly access magic \".phar\" directory or files within it",
        ));
    }
    if let Err(reason) = path_check(path) {
        return Err(error(&format!(
            "phar error: invalid path \"{name}\" contains {reason}"
        )));
    }
    let a = match existing {
        Some(archive) => archive,
        None => archive_for_write(vm, &parsed.arch)?,
    };
    {
        let mut ar = a.borrow_mut();
        if ar.find(path).is_some_and(|entry| !entry.is_dir) {
            return Err(error(&format!(
                "phar error: path \"{name}\" exists and is a not a directory"
            )));
        }
        if ar.find(path).is_some() || ar.virtual_dirs.contains(path) {
            return Err(error("directory already exists"));
        }
        ar.add_virtual_dirs(path);
        ar.manifest.push(super::Entry {
            filename: path.to_vec(),
            is_dir: true,
            flags: super::PHAR_ENT_PERM_DEF_DIR,
            is_crc_checked: true,
            is_modified: true,
            ..super::Entry::default()
        });
        ar.is_modified = true;
    }
    flush(vm, &a)
}

/// `phar_wrapper_rmdir`.
pub fn rmdir(vm: &mut Vm, url: &[u8]) -> Result<(), String> {
    vm.ext.phar.cwd = vm.cwd.as_bytes().to_vec();
    let Some((arch, _)) = super::split_fname(&vm.ext.phar, url, 2, 2) else {
        return Err(format!(
            "phar error: cannot remove directory \"{}\", no phar archive specified, or phar archive does not exist",
            String::from_utf8_lossy(url)
        ));
    };
    let existing = archive_for(vm, &arch).ok();
    let is_data = existing.as_ref().is_some_and(|a| a.borrow().is_data);
    if readonly(vm) && !is_data {
        return Err(format!(
            "phar error: cannot rmdir directory \"{}\", write operations disabled",
            String::from_utf8_lossy(url)
        ));
    }
    let parsed = parse_url(vm, url, b"w", false)?;
    if is_data {
        return Err(format!(
            "Cannot create phar '{}', file extension (or combination) not recognised or the directory does not exist",
            String::from_utf8_lossy(&parsed.arch)
        ));
    }
    let path = parsed.path.strip_prefix(b"/").unwrap_or(&parsed.path);
    let name = String::from_utf8_lossy(path);
    let arch = String::from_utf8_lossy(&parsed.arch);
    let error = |reason: &str| {
        format!("phar error: cannot remove directory \"{name}\" in phar \"{arch}\", {reason}")
    };
    if path_is_magic_phar(path) {
        return Err(error(
            "phar error: cannot directly access magic \".phar\" directory or files within it",
        ));
    }
    if let Err(reason) = path_check(path) {
        return Err(error(&format!(
            "phar error: invalid path \"{name}\" contains {reason}"
        )));
    }
    let a = match existing {
        Some(archive) => archive,
        None => archive_for_write(vm, &parsed.arch)?,
    };
    {
        let mut ar = a.borrow_mut();
        if ar.find(path).is_some_and(|entry| !entry.is_dir) {
            return Err(error(&format!(
                "phar error: path \"{name}\" exists and is a not a directory"
            )));
        }
        if ar.find(path).is_none() && !ar.virtual_dirs.contains(path) {
            return Err(error("directory does not exist"));
        }
        let mut prefix = path.to_vec();
        prefix.push(b'/');
        let nonempty = ar.live_entries().any(|e| e.filename.starts_with(&prefix))
            || ar.virtual_dirs.iter().any(|dir| dir.starts_with(&prefix));
        if nonempty {
            return Err("phar error: Directory not empty".to_owned());
        }
        if ar.find(path).is_none() {
            ar.virtual_dirs.remove(path);
            return Ok(());
        }
        ar.manifest.retain(|e| e.filename != path);
        ar.virtual_dirs.remove(path);
        ar.is_modified = true;
    }
    flush(vm, &a)
}

/// `phar_wrapper_rename` (stream.c:735).
pub fn rename(vm: &mut Vm, from: &[u8], to: &[u8]) -> Result<(), String> {
    let from_url = String::from_utf8_lossy(from);
    let to_url = String::from_utf8_lossy(to);
    let error = |reason: &str| {
        format!("phar error: cannot rename \"{from_url}\" to \"{to_url}\": {reason}")
    };
    let mut resolve = |url: &[u8]| {
        let invalid = || {
            error(&format!(
                "invalid or non-writable url \"{}\"",
                String::from_utf8_lossy(url)
            ))
        };
        // Writable stream URLs require an executable archive filename.
        let parsed = parse_url(vm, url, b"wb", true).map_err(|_| invalid())?;
        let cached = vm.ext.phar.get(&parsed.arch);
        let fname = cached.as_ref().map_or_else(
            || fs::abs_path(vm, &parsed.arch),
            |archive| archive.borrow().fname.clone(),
        );
        if fs::check_open_basedir(vm, &fname) || !crate::sandbox::check_fs(vm, &fname, true) {
            return Err(invalid());
        }
        let executable = |create| super::detect_ext(&vm.ext.phar, &parsed.arch, 1, create, true).ok;
        if !executable(0) && !executable(1) {
            return Err(invalid());
        }
        let archive = if cached.is_some() {
            cached
        } else if executable(0) {
            Some(archive_for(vm, &fname).map_err(|_| invalid())?)
        } else {
            None
        };
        Ok((parsed, archive))
    };
    let (from, archive) = resolve(from)?;
    let (to, _) = resolve(to)?;
    if from.arch != to.arch {
        // stream.c:784 uses a comma, not the usual ": reason" form.
        return Err(format!(
            "phar error: cannot rename \"{from_url}\" to \"{to_url}\", not within the same phar archive"
        ));
    }
    let src = &from.path[1..];
    let dst = &to.path[1..];
    for name in [src, dst] {
        if name.is_empty() || path_is_magic_phar(name) || path_check(name).is_err() {
            return Err(error("invalid archive entry path"));
        }
    }

    let missing = || {
        format!(
            "phar error: cannot rename \"{from_url}\" to \"{to_url}\" from extracted phar archive, source does not exist"
        )
    };
    let a = archive.ok_or_else(missing)?;
    let descendant = |name: &[u8]| {
        name.strip_prefix(src)
            .filter(|suffix| suffix.first() == Some(&b'/'))
            .map(|suffix| [dst, suffix].concat())
    };
    let move_mounts = |ar: &mut Archive, is_dir| {
        ar.mounts = std::mem::take(&mut ar.mounts)
            .into_iter()
            .map(|(name, mount)| {
                let name = if name == src {
                    dst.to_vec()
                } else if is_dir {
                    descendant(&name).unwrap_or(name)
                } else {
                    name
                };
                (name, mount)
            })
            .collect();
    };
    let (previous_manifest, previous_dirs, previous_mounts, was_modified) = {
        let mut ar = a.borrow_mut();
        let source = ar.manifest.iter().position(|e| e.filename == src);
        let is_dir = match source.map(|i| &ar.manifest[i]) {
            Some(entry) if entry.is_deleted => {
                return Err(format!(
                    "phar error: cannot rename \"{from_url}\" to \"{to_url}\" from extracted phar archive, source has been deleted"
                ));
            }
            Some(entry) => entry.is_dir,
            None if ar.virtual_dirs.contains(src) => true,
            None if let Some(mount) = ar.mounts.get(src) => {
                if src == dst {
                    return Ok(());
                }
                if ar.find(dst).is_some() || ar.mounts.contains_key(dst) {
                    return Err(error("destination already exists"));
                }
                let is_dir = mount.is_dir;
                move_mounts(&mut ar, is_dir);
                return Ok(());
            }
            None => return Err(missing()),
        };
        if src == dst {
            return Ok(());
        }

        let previous = (
            ar.manifest.clone(),
            ar.virtual_dirs.clone(),
            ar.mounts.clone(),
            ar.is_modified,
        );
        let target_slot = if let Some(slot) = source {
            let mut moved = ar.manifest[slot].clone();
            if !moved.is_dir && moved.content.is_none() {
                let image = vm.ext.phar.stream_image(&ar).map_err(|e| error(&e))?;
                moved.content =
                    Some(entry_content(&image, &moved, &ar.fname).map_err(|e| error(&e))?);
            }
            moved.filename = dst.to_vec();
            moved.is_modified = true;
            ar.manifest[slot].is_deleted = true;
            if let Some(target) = ar.manifest.iter().position(|e| e.filename == dst) {
                ar.manifest[target] = moved;
                Some(target)
            } else {
                let target = ar.manifest.len();
                ar.manifest.push(moved);
                Some(target)
            }
        } else {
            None
        };

        if is_dir {
            for (slot, entry) in ar.manifest.iter_mut().enumerate() {
                if !entry.is_deleted
                    && Some(slot) != target_slot
                    && let Some(name) = descendant(&entry.filename)
                {
                    entry.filename = name;
                    entry.is_modified = true;
                }
            }
            let mut names = std::collections::HashSet::new();
            for entry in ar.manifest.iter_mut().rev().filter(|e| !e.is_deleted) {
                if !names.insert(entry.filename.clone()) {
                    entry.is_deleted = true;
                }
            }
            ar.virtual_dirs = ar
                .virtual_dirs
                .iter()
                .map(|dir| {
                    if dir == src {
                        dst.to_vec()
                    } else {
                        descendant(dir).unwrap_or_else(|| dir.clone())
                    }
                })
                .collect();
            move_mounts(&mut ar, true);
        }
        ar.add_virtual_dirs(dst);
        ar.is_modified = true;
        previous
    };

    if a.borrow().donotflush {
        return Ok(());
    }
    if let Err(reason) = flush(vm, &a) {
        let mut ar = a.borrow_mut();
        ar.manifest = previous_manifest;
        ar.virtual_dirs = previous_dirs;
        ar.mounts = previous_mounts;
        ar.is_modified = was_modified;
        return Err(error(&reason));
    }
    // A later rename of the old path behaves like any missing entry after flush.
    a.borrow_mut().manifest.retain(|entry| !entry.is_deleted);
    Ok(())
}

/// Whether a path names the archive itself (`phar://host` with no entry).
pub fn is_archive_url(url: &[u8]) -> bool {
    url.strip_prefix(b"phar://")
        .is_some_and(|rest| !rest.contains(&b'/'))
}

/// The entry name the currently executing file has inside its archive.
pub fn current_entry(vm: &Vm) -> Option<(Rc<RefCell<Archive>>, Vec<u8>)> {
    let (file, _) = vm.current_location();
    let f = file.as_bytes();
    let rest = f.strip_prefix(b"phar://")?;
    let a = vm.ext.phar.get(rest)?;
    let fname = a.borrow().fname.clone();
    let name = rest
        .strip_prefix(fname.as_slice())?
        .strip_prefix(b"/")?
        .to_vec();
    Some((a, name))
}

/// Reject a method call on an object that never got an archive.
pub fn archive_of(vm: &mut Vm, o: &crate::object::ZObj) -> Option<Rc<RefCell<Archive>>> {
    if let Some(a) = crate::builtins::spl_directory::with_fs(o, |d| d.phar.clone()).flatten() {
        return Some(a);
    }
    // phar_oo_001: LogicException so a catch (LogicException) can continue.
    vm.throw_error(
        "LogicException",
        "Cannot call method on an uninitialized Phar object",
    );
    None
}

pub(crate) fn this_archive(vm: &mut Vm) -> Option<Rc<RefCell<Archive>>> {
    let o = this_obj(vm)?;
    archive_of(vm, &o)
}

/// `phar_validate_alias`.
pub fn validate_alias(alias: &[u8]) -> bool {
    !alias
        .iter()
        .any(|&c| matches!(c, b'/' | b'\\' | b':' | b';' | b'\n' | b'\r'))
}

/// Store a new archive in the VM's cache.
pub fn register(vm: &mut Vm, a: Rc<RefCell<Archive>>) {
    vm.ext.phar.insert(a);
}

/// A `ZStr` naming an entry, as `phar://archive/name`.
pub fn entry_url(a: &Archive, name: &[u8]) -> ZStr {
    let mut v = b"phar://".to_vec();
    v.extend_from_slice(&a.fname);
    v.push(b'/');
    v.extend_from_slice(name);
    ZStr::new(v)
}

/// `(archive, entry)` for a `phar://` URL, without opening anything.
pub fn split_url(vm: &mut Vm, url: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    vm.ext.phar.cwd = vm.cwd.as_bytes().to_vec();
    super::split_fname(&vm.ext.phar, url, 2, 0)
}

pub(crate) fn note_include(vm: &mut Vm, url: &[u8]) {
    if vm.ext.phar.entry_directory.is_some() {
        return;
    }
    let Some((_, entry)) = split_url(vm, url) else {
        return;
    };
    let internal = entry.strip_prefix(b"/").unwrap_or(&entry);
    if internal.is_empty() || internal == b".phar/stub.php" {
        return;
    }
    let directory = internal
        .iter()
        .rposition(|&byte| byte == b'/')
        .map_or(&b""[..], |end| &internal[..end]);
    vm.ext.phar.entry_directory = Some(directory.to_vec());
}

/// `opened_path` for a stub include of `phar://archive` (stream.c:249/290):
/// `__FILE__` and `Phar::mapPhar()` see the plain archive path, not the URL.
pub(crate) fn include_opened_path(vm: &mut Vm, url: &[u8]) -> Option<Vec<u8>> {
    if url.len() < 7 || !url[..7].eq_ignore_ascii_case(b"phar://") {
        return None;
    }
    let (arch, entry) = split_url(vm, url)?;
    let internal = entry.strip_prefix(b"/").unwrap_or(&entry);
    if !internal.is_empty() && internal != b".phar/stub.php" {
        return None;
    }
    let a = archive_for(vm, &arch).ok()?;
    Some(a.borrow().fname.clone())
}

fn intercept_archive(vm: &mut Vm, path: &[u8]) -> Option<Rc<RefCell<Archive>>> {
    if !vm.ext.phar.intercepted
        || path.is_empty()
        || path.starts_with(b"/")
        || path.contains(&0)
        || path.windows(3).any(|part| part == b"://")
    {
        return None;
    }
    running_archive(vm)
}

fn running_archive(vm: &mut Vm) -> Option<Rc<RefCell<Archive>>> {
    let (executed, _) = vm.current_location();
    if !executed
        .as_bytes()
        .get(..7)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case(b"phar://"))
    {
        return None;
    }
    let (arch, _) = split_url(vm, executed.as_bytes())?;
    archive_for(vm, &arch).ok()
}

fn relative_entry(path: &[u8], directory: &[u8]) -> Vec<u8> {
    let normalized = if path.starts_with(b"./") && !directory.is_empty() {
        super::fix_filepath(&[directory, &path[1..]].concat(), false)
    } else {
        super::fix_filepath(path, false)
    };
    normalized[1..].to_vec()
}

/// The archive directory is searched before the ordinary include_path.
pub(crate) fn relative_include_path(vm: &mut Vm, path: &[u8]) -> Option<ZStr> {
    let directory = vm.ext.phar.entry_directory.as_deref()?.to_vec();
    if directory.is_empty() || path.is_empty() {
        return None;
    }
    let archive = running_archive(vm)?;
    let archive = archive.borrow();
    let entry = relative_entry(path, &directory);
    if archive.find(&entry).is_some_and(|entry| !entry.is_dir) {
        return Some(entry_url(&archive, &entry));
    }
    if path.starts_with(b"./") || path.starts_with(b"../") {
        return None;
    }
    let entry = relative_entry(&[&directory[..], b"/", path].concat(), b"");
    archive.find(&entry).filter(|entry| !entry.is_dir)?;
    Some(entry_url(&archive, &entry))
}

/// `phar_get_name_for_relative_paths`: ordinary relative reads fall back to
/// their original filesystem path when the archive has no matching entry.
pub(crate) fn intercepted_file(
    vm: &mut Vm,
    path: &[u8],
    use_include_path: bool,
) -> Option<Vec<u8>> {
    let archive = intercept_archive(vm, path)?;
    let archive = archive.borrow();
    let directory = vm.ext.phar.entry_directory.as_deref().unwrap_or_default();
    if !use_include_path || !directory.is_empty() {
        let entry = relative_entry(path, directory);
        if archive.find(&entry).is_some() {
            return Some(entry_url(&archive, &entry).as_bytes().to_vec());
        }
    }
    if !use_include_path {
        return None;
    }
    if !directory.is_empty() && !path.starts_with(b"./") && !path.starts_with(b"../") {
        let entry = relative_entry(&[directory, b"/", path].concat(), b"");
        if archive.find(&entry).is_some() || archive.virtual_dirs.contains(&entry) {
            return Some(entry_url(&archive, &entry).as_bytes().to_vec());
        }
    }
    drop(archive);
    use crate::platform::OsStrExt;
    vm.resolve_include_path(vm.caller_frame_idx(), path)
        .map(|found| found.as_os_str().as_bytes().to_vec())
}

pub(crate) fn intercepted_dir(vm: &mut Vm, path: &[u8]) -> Option<Vec<u8>> {
    let archive = intercept_archive(vm, path)?;
    let directory = vm.ext.phar.entry_directory.as_deref().unwrap_or_default();
    let entry = relative_entry(path, directory);
    Some(entry_url(&archive.borrow(), &entry).as_bytes().to_vec())
}

/// Outer `None` means the filesystem operation was not intercepted. Inner
/// `None` means the archive was checked and the entry was missing.
pub(crate) fn intercepted_stat(
    vm: &mut Vm,
    path: &[u8],
    manifest_only: bool,
) -> Option<Option<(fs::StatBuf, bool)>> {
    let archive = intercept_archive(vm, path)?;
    let archive = archive.borrow();
    let directory = vm.ext.phar.entry_directory.as_deref().unwrap_or_default();
    let entry = relative_entry(path, directory);
    let lookup = |name: &[u8]| {
        if let Some(entry) = archive.find(name) {
            let mut stat = entrystat(&archive, entry);
            if entry.link.is_some() {
                stat.mode |= 0o120000;
            }
            Some((to_stat_buf(stat), false))
        } else if !manifest_only && archive.virtual_dirs.contains(name) {
            Some((to_stat_buf(dirstat(&archive)), true))
        } else {
            None
        }
    };
    Some(lookup(&entry).or_else(|| {
        if manifest_only || directory.is_empty() || !path.starts_with(b"./") {
            None
        } else {
            lookup(&relative_entry(path, b""))
        }
    }))
}

/// The `Zval` form of `Phar::getSignature()`.
pub fn signature_array(a: &Archive) -> Zval {
    let Some(sig) = &a.signature else {
        return Zval::Bool(false);
    };
    let mut arr = crate::array::ZArray::new();
    arr.set(
        crate::array::Key::from("hash"),
        Zval::Str(ZStr::from_slice(sig)),
    );
    arr.set(
        crate::array::Key::from("hash_type"),
        Zval::from(super::sig_name(a.sig_flags)),
    );
    Zval::arr(arr)
}
