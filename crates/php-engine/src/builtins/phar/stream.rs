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
    Archive, Entry, PHAR_ENT_PERM_MASK, entry_bytes, entry_content, flush, path_check,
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
        // the two distinct messages phar_split_fname's caller picks between
        if let Some(host) = host_only(url) {
            return Err(format!(
                "phar error: no directory in \"{}\", must have at least phar://{}/ for root directory (always use full path to a new phar)",
                String::from_utf8_lossy(url),
                String::from_utf8_lossy(&host)
            ));
        }
        return Err(format!(
            "phar error: invalid url or non-existent phar \"{}\"",
            String::from_utf8_lossy(url)
        ));
    };
    if for_create == 2 || (mode.first() == Some(&b'r') && mode.get(1) == Some(&b'+')) {
        if readonly(vm) {
            let existing = vm.ext.phar.get(&arch);
            let is_data = existing.as_ref().is_some_and(|a| a.borrow().is_data);
            if !is_data {
                return Err(
                    "phar error: write operations disabled by the php.ini setting phar.readonly"
                        .into(),
                );
            }
        }
    }
    let _ = quiet;
    Ok(PhpUrl { arch, path: entry })
}

/// `phar://HOST` with nothing after the host: the host part alone.
fn host_only(url: &[u8]) -> Option<Vec<u8>> {
    let rest = url.strip_prefix(b"phar://")?;
    let end = rest.iter().position(|&c| c == b'/')?;
    Some(rest[..end].to_vec())
}

/// The archive for a URL host, opening it from disk when it is not cached yet.
pub fn archive_for(vm: &mut Vm, arch: &[u8]) -> Result<Rc<RefCell<Archive>>, String> {
    vm.ext.phar.cwd = vm.cwd.as_bytes().to_vec();
    if let Some(a) = vm.ext.phar.get(arch) {
        return Ok(a);
    }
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

/// `phar_get_entry_data`: the entry under `path` (no leading slash).
pub fn get_entry(
    vm: &mut Vm,
    arch: &[u8],
    path: &[u8],
    allow_dir: u8,
    for_write: bool,
) -> Result<(Rc<RefCell<Archive>>, Vec<u8>, bool), String> {
    let a = archive_for(vm, arch)?;
    if for_write && readonly(vm) && !a.borrow().is_data {
        return Err(format!(
            "phar error: file \"{}\" in phar \"{}\" cannot be opened for writing, disabled by ini setting",
            String::from_utf8_lossy(path),
            String::from_utf8_lossy(arch)
        ));
    }
    let (is_dir, exists, virt) = {
        let ar = a.borrow();
        if path_is_magic_phar(path) {
            return Err(
                "phar error: cannot directly access magic \".phar\" directory or files within it"
                    .into(),
            );
        }
        match ar.find(path) {
            Some(e) => (e.is_dir, true, false),
            None => (false, false, ar.virtual_dirs.contains(path)),
        }
    };
    if path_check(path).is_err() {
        let e = path_check(path).err().unwrap();
        return Err(format!(
            "phar error: invalid path \"{}\" contains {e}",
            String::from_utf8_lossy(path)
        ));
    }
    if !exists && !virt {
        if allow_dir == 1 && for_write && !readonly(vm) {
            // a brand new entry the caller will write
            return Ok((a, path.to_vec(), false));
        }
        if allow_dir > 0 && virt {
            return Ok((a, path.to_vec(), true));
        }
        return Err(format!(
            "phar error: \"{}\" is not a file in phar \"{}\"",
            String::from_utf8_lossy(path),
            String::from_utf8_lossy(arch)
        ));
    }
    if exists && !is_dir && allow_dir == 2 {
        return Err(format!(
            "phar error: path \"{}\" exists and is a not a directory",
            String::from_utf8_lossy(path)
        ));
    }
    if exists && is_dir && allow_dir == 1 {
        return Err(format!(
            "phar error: path \"{}\" is a directory",
            String::from_utf8_lossy(path)
        ));
    }
    Ok((a, path.to_vec(), virt && !exists))
}

/// `phar_wrapper_open_url` (stream.c:161).
pub fn open(
    vm: &mut Vm,
    url: &[u8],
    mode: &[u8],
    readable: bool,
    writable: bool,
    fname: &str,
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
    if !is_write && path.is_empty() && readable {
        // the archive's stub, handed to `include`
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
        let halt = a.borrow().halt_offset as usize;
        let stub = raw[..halt.min(raw.len())].to_vec();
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
    let allow_dir = if is_write { 1 } else { 0 };
    let (a, name, virt) = match get_entry(vm, &parsed.arch, &path, allow_dir, is_write) {
        Ok(x) => x,
        Err(e) => {
            vm.warn(format!(
                "{fname}({}): Failed to open stream: {e}",
                String::from_utf8_lossy(url)
            ));
            return None;
        }
    };
    if virt {
        vm.warn(format!(
            "{fname}({}): Failed to open stream: phar error: \"{}\" is not a file in phar \"{}\"",
            String::from_utf8_lossy(url),
            String::from_utf8_lossy(&name),
            String::from_utf8_lossy(&parsed.arch)
        ));
        return None;
    }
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
    let validation = {
        let archive = a.borrow();
        archive.find(&name).map(|entry| {
            entry_bytes(&raw, entry, &archive.fname).map(|bytes| match bytes {
                Cow::Owned(bytes) if !is_write => Some((EntryImage::new(entry), bytes)),
                _ => None,
            })
        })
    };
    let decoded = match validation {
        Some(Ok(decoded)) => decoded,
        Some(Err(msg)) if !is_write => {
            vm.warn(format!(
                "{fname}({}): Failed to open stream: {msg}",
                String::from_utf8_lossy(url)
            ));
            return None;
        }
        None if !is_write => {
            vm.warn(format!(
                "{fname}({}): Failed to open stream: phar error: \"{}\" is not a file in phar \"{}\"",
                String::from_utf8_lossy(url),
                String::from_utf8_lossy(&name),
                String::from_utf8_lossy(&parsed.arch)
            ));
            return None;
        }
        _ => None,
    };
    if !is_write && let Some(entry) = a.borrow_mut().find_mut(&name) {
        entry.is_crc_checked = true;
    }
    let stream = super::stream::PharStream {
        archive: a.clone(),
        raw,
        decoded,
        name,
        pos: 0,
        dirty: false,
        writable,
    };
    let mut o = Opened::new(
        StreamData::Phar(Box::new(stream)),
        Some("phar"),
        "phar stream",
        mode,
    );
    o.read_only = !writable;
    Some(o)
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
}

impl Drop for PharStream {
    fn drop(&mut self) {
        super::release_backing_stream(&self.archive);
    }
}

impl PharStream {
    fn bytes<'a>(&'a self, archive: &'a Archive) -> Cow<'a, [u8]> {
        let Some(entry) = archive.find(&self.name) else {
            return Cow::Borrowed(&[]);
        };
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
        if let Some(entry) = archive.find(&self.name)
            && entry.content.is_none()
            && !entry.is_dir
            && entry.compression() == 0
        {
            let start = entry.offset as usize;
            let end = start + entry.uncompressed_filesize as usize;
            if end <= self.raw.len() {
                return StreamContents::Archive(self.raw.clone(), start..end);
            }
        }
        StreamContents::Owned(self.bytes(&archive).into_owned())
    }

    pub fn read_into(&mut self, out: &mut [u8]) -> (usize, bool) {
        let archive = self.archive.borrow();
        let all = self.bytes(&archive);
        let start = self.pos.min(all.len());
        let count = out.len().min(all.len() - start);
        let end = start + count;
        out[..count].copy_from_slice(&all[start..end]);
        let at_end = end == all.len();
        drop(all);
        self.pos = end;
        (count, at_end)
    }

    pub fn write(&mut self, data: &[u8]) -> Option<usize> {
        let mut ar = self.archive.borrow_mut();
        let mut cur = match ar.find(&self.name) {
            Some(e) => match &e.content {
                Some(c) => c.clone(),
                None => entry_content(&self.raw, e, &ar.fname).unwrap_or_default(),
            },
            None => Vec::new(),
        };
        if self.pos > cur.len() {
            cur.resize(self.pos, 0);
        }
        let end = self.pos + data.len();
        if end > cur.len() {
            cur.resize(end, 0);
        }
        cur[self.pos..end].copy_from_slice(data);
        self.pos = end;
        match ar.find_mut(&self.name) {
            Some(e) => {
                e.content = Some(cur.clone());
                e.is_modified = true;
                e.uncompressed_filesize = cur.len() as u32;
                e.compressed_filesize = cur.len() as u32;
                e.crc32 = crc32fast::hash(&cur);
                e.is_crc_checked = true;
            }
            None => {
                let mut e = super::Entry {
                    filename: self.name.clone(),
                    content: Some(cur.clone()),
                    uncompressed_filesize: cur.len() as u32,
                    compressed_filesize: cur.len() as u32,
                    crc32: crc32fast::hash(&cur),
                    flags: super::PHAR_ENT_PERM_DEF_FILE,
                    is_crc_checked: true,
                    is_modified: true,
                    timestamp: now(),
                    ..super::Entry::default()
                };
                e.offset = 0;
                ar.add_virtual_dirs(&self.name);
                ar.manifest.push(e);
            }
        }
        ar.is_modified = true;
        self.dirty = true;
        Some(data.len())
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
        let target = base + offset;
        // phar_stream_seek only refuses beyond the entry's size; a negative
        // target wraps in C and lands inside the file, so clamp it to zero
        let target = target.max(0);
        if target > len {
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
    match ar.find(internal) {
        Some(e) => Some(entrystat(&ar, e)),
        None if ar.virtual_dirs.contains(internal) => Some(dirstat(&ar)),
        None => None,
    }
}

/// `stat` on a URL as a `StatBuf`, for `fs::do_stat`.
pub fn stat_buf(vm: &mut Vm, url: &[u8]) -> Option<fs::StatBuf> {
    let st = stat_url(vm, url)?;
    Some(fs::StatBuf {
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
    })
}

/// `phar_make_dirstream`: the entries directly under `dir`.
pub fn read_dir(vm: &mut Vm, url: &[u8]) -> Option<Vec<Vec<u8>>> {
    let parsed = parse_url(vm, url, b"r", true).ok()?;
    let a = archive_for(vm, &parsed.arch).ok()?;
    let internal = parsed
        .path
        .strip_prefix(b"/")
        .unwrap_or(&parsed.path)
        .to_vec();
    if internal.is_empty() {
        return Some(lists_of(&a.borrow(), b""));
    }
    let ar = a.borrow();
    if let Some(e) = ar.find(&internal)
        && !e.is_dir
    {
        return None;
    }
    let mut buf = internal.clone();
    if !buf.is_empty() {
        buf.push(b'/');
    }
    let has_children = ar
        .live_entries()
        .any(|e| e.filename.starts_with(&buf) || (e.is_dir && e.filename == internal));
    if !has_children && !ar.virtual_dirs.contains(&internal) {
        return None;
    }
    Some(lists_of(&ar, &buf))
}

/// `phar_make_dirstream`'s body: sorted names. Phar's dirstream has no `.` or
/// `..` entries, not even for a subdirectory.
fn lists_of(a: &Archive, prefix: &[u8]) -> Vec<Vec<u8>> {
    let mut names: Vec<Vec<u8>> = Vec::new();
    for e in a.live_entries() {
        if !e.filename.starts_with(prefix) || e.filename.len() == prefix.len() {
            continue;
        }
        let rest = &e.filename[prefix.len()..];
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
pub fn unlink(vm: &mut Vm, url: &[u8]) -> Result<(), String> {
    let parsed = parse_url(vm, url, b"rb", false)?;
    let path = parsed
        .path
        .strip_prefix(b"/")
        .unwrap_or(&parsed.path)
        .to_vec();
    let a = archive_for(vm, &parsed.arch)?;
    if readonly(vm) && !a.borrow().is_data {
        return Err(
            "phar error: write operations disabled by the php.ini setting phar.readonly".into(),
        );
    }
    {
        let mut ar = a.borrow_mut();
        let Some(idx) = ar
            .manifest
            .iter()
            .position(|e| !e.is_deleted && e.filename == path)
        else {
            return Err(format!(
                "phar error: cannot remove \"{}\" from phar \"{}\", file does not exist",
                String::from_utf8_lossy(&path),
                String::from_utf8_lossy(&parsed.arch)
            ));
        };
        ar.manifest[idx].is_deleted = true;
        ar.is_modified = true;
    }
    flush(vm, &a)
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

/// Whether a path names the archive itself (`phar://host` with no entry).
pub fn is_archive_url(url: &[u8]) -> bool {
    url.strip_prefix(b"phar://")
        .is_some_and(|rest| !rest.contains(&b'/'))
}

/// The running archive, for `Phar::running()`.
pub fn current(vm: &Vm) -> Option<Rc<RefCell<Archive>>> {
    let (file, _) = vm.current_location();
    let f = file.as_bytes();
    if !f.starts_with(b"phar://") {
        return None;
    }
    vm.ext.phar.get(&f[7..])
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
    vm.plain_error("Cannot call method on an uninitialized Phar object");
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
