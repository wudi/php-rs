//! ext/phar (`ext/phar/phar.c`, `phar_object.c`, `zip.c`, `tar.c`, `stream.c`,
//! `util.c`, `dirstream.c`).
//!
//! The phar container is written and parsed here; DEFLATE and bzip2 payloads
//! go through libz/libbz2 (`zlib.rs`, `bz2.rs`), and zip-based phars through
//! the independent Phar ZIP container reader/writer, so no compression codec
//! is reimplemented.
//!
//! The archive cache is `PHAR_G(phar_fname_map)`: one `Rc<RefCell<Archive>>`
//! per expanded filename, shared by Phar/PharData objects, the `phar://`
//! wrapper and the file-function interceptors.

use std::borrow::Cow;
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
#[cfg(not(target_os = "wasi"))]
use std::os::unix::fs::MetadataExt;
use std::rc::Rc;

use crate::vm::Vm;
use crate::zval::ZStr;

mod compression;
pub mod objects;
pub mod stream;
pub mod tar;
mod web;
pub mod zipfmt;

/// `PHP_PHAR_API_VERSION`.
pub const API_VERSION: &str = "1.1.1";
/// `PHAR_API_VERSION` / `PHAR_API_VERSION_NODIR` (phar_internal.h:36).
pub const PHAR_API_VERSION: u16 = 0x1110;
pub const PHAR_API_VERSION_NODIR: u16 = 0x1100;
pub const PHAR_API_MIN_READ: u16 = 0x1000;
pub const PHAR_API_VER_MASK: u16 = 0xFFF0;

/// `PHP_PHAR_VERSION` (phar.c:3565).
pub const VERSION: &str = crate::builtins::constants::PHP_VERSION;

// manifest flags (phar_internal.h:42)
pub const PHAR_HDR_SIGNATURE: u32 = 0x0001_0000;
pub const PHAR_FILE_COMPRESSION_MASK: u32 = 0x00F0_0000;
pub const PHAR_FILE_COMPRESSED_GZ: u32 = 0x0010_0000;
pub const PHAR_FILE_COMPRESSED_BZ2: u32 = 0x0020_0000;

// entry flags
pub const PHAR_ENT_COMPRESSION_MASK: u32 = 0x0000_F000;
pub const PHAR_ENT_COMPRESSED_NONE: u32 = 0;
pub const PHAR_ENT_COMPRESSED_GZ: u32 = 0x0000_1000;
pub const PHAR_ENT_COMPRESSED_BZ2: u32 = 0x0000_2000;
pub const PHAR_ENT_PERM_MASK: u32 = 0x0000_01FF;
pub const PHAR_ENT_PERM_DEF_FILE: u32 = 0x0000_01B6;
pub const PHAR_ENT_PERM_DEF_DIR: u32 = 0x0000_01FF;

// signature types
pub const PHAR_SIG_MD5: u32 = 0x0001;
pub const PHAR_SIG_SHA1: u32 = 0x0002;
pub const PHAR_SIG_SHA256: u32 = 0x0003;
pub const PHAR_SIG_SHA512: u32 = 0x0004;
pub const PHAR_SIG_OPENSSL: u32 = 0x0010;
pub const PHAR_SIG_OPENSSL_SHA256: u32 = 0x0011;
pub const PHAR_SIG_OPENSSL_SHA512: u32 = 0x0012;

// archive formats
pub const PHAR_FORMAT_SAME: i64 = 0;
pub const PHAR_FORMAT_PHAR: i64 = 1;
pub const PHAR_FORMAT_TAR: i64 = 2;
pub const PHAR_FORMAT_ZIP: i64 = 3;

/// `MANIFEST_FIXED_LEN` (phar.c:722).
const MANIFEST_FIXED_LEN: usize = 18;

/// One `phar_entry_info`.
#[derive(Clone, Default)]
pub struct Entry {
    pub filename: Vec<u8>,
    pub uncompressed_filesize: u32,
    pub timestamp: u32,
    pub compressed_filesize: u32,
    pub crc32: u32,
    pub flags: u32,
    /// raw serialized metadata, as stored in the manifest
    pub metadata: Option<ZStr>,
    /// absolute offset of the (possibly compressed) contents in the archive
    pub offset: u64,
    /// offset of the zip/tar local header
    pub header_offset: u64,
    pub is_dir: bool,
    pub is_deleted: bool,
    pub is_modified: bool,
    pub is_crc_checked: bool,
    pub is_zip: bool,
    pub is_tar: bool,
    pub inode: u16,
    /// `phar_entry_info.fileinfo_lock_count`: live `PharFileInfo` holders.
    pub fileinfo_lock_count: u32,
    /// new or modified contents (always uncompressed)
    pub content: Option<Vec<u8>>,
    /// tar symlink target, when the entry is a link
    pub link: Option<Vec<u8>>,
}

impl Entry {
    pub fn compression(&self) -> u32 {
        self.flags & PHAR_ENT_COMPRESSION_MASK
    }

    /// `phar_entry_can_remove`: no open entry streams and no PharFileInfo hold.
    pub fn can_remove(&self) -> bool {
        self.fileinfo_lock_count == 0
    }
}

#[derive(Default)]
pub struct Manifest {
    entries: Vec<Entry>,
    by_name: OnceCell<HashMap<Vec<u8>, usize>>,
}

impl Manifest {
    fn find(&self, name: &[u8]) -> Option<&Entry> {
        // A short manifest is cheaper to scan than to index.
        if self.entries.len() < 64 {
            return self
                .entries
                .iter()
                .find(|e| !e.is_deleted && e.filename == name);
        }
        let by_name = self.by_name.get_or_init(|| {
            let mut index = HashMap::with_capacity(self.entries.len());
            for (slot, entry) in self.entries.iter().enumerate() {
                if !entry.is_deleted {
                    index.entry(entry.filename.clone()).or_insert(slot);
                }
            }
            index
        });
        by_name.get(name).map(|&slot| &self.entries[slot])
    }

    /// Lookup that still sees `is_deleted` entries (url_stat / PharFileInfo).
    fn find_any(&self, name: &[u8]) -> Option<&Entry> {
        self.entries.iter().rev().find(|e| e.filename == name)
    }
}

impl Clone for Manifest {
    fn clone(&self) -> Self {
        Self {
            entries: self.entries.clone(),
            by_name: OnceCell::new(),
        }
    }
}

impl std::ops::Deref for Manifest {
    type Target = Vec<Entry>;

    fn deref(&self) -> &Self::Target {
        &self.entries
    }
}

impl std::ops::DerefMut for Manifest {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // Any mutable access can change names, offsets in the vector, or deletion state.
        self.by_name.take();
        &mut self.entries
    }
}

/// One `phar_archive_data`.
pub struct Archive {
    pub fname: Vec<u8>,
    pub alias: Vec<u8>,
    pub is_temporary_alias: bool,
    pub manifest: Manifest,
    /// Live wrapper streams grouped by entry, independent of manifest rewrites.
    pub(crate) open_entries: HashMap<Vec<u8>, std::rc::Weak<()>>,
    pub virtual_dirs: HashSet<Vec<u8>>,
    /// Request-local entries backed by the filesystem.
    pub mounts: BTreeMap<Vec<u8>, Mount>,
    pub flags: u32,
    pub halt_offset: u64,
    pub version: String,
    pub sig_flags: u32,
    /// hex digest as `getSignature()` reports it
    pub signature: Option<Vec<u8>>,
    pub is_zip: bool,
    pub is_tar: bool,
    pub is_data: bool,
    pub is_modified: bool,
    pub is_writeable: bool,
    pub is_brandnew: bool,
    pub donotflush: bool,
    /// archive-level metadata (raw serialized)
    pub metadata: Option<ZStr>,
    /// Live value from `setMetadata` (`phar_metadata_tracker.val`). When set,
    /// `getMetadata()` with no options returns this instead of re-unserializing.
    pub metadata_val: Option<crate::zval::Zval>,
    pub min_timestamp: u32,
    pub max_timestamp: u32,
    pub ext_len: usize,
    /// whole-file compression (`PHAR_FILE_COMPRESSED_*`)
    pub compression: u32,
    /// The native PHAR's open file, which may outlive a rename of its path.
    backing_file: Option<File>,
    /// In-memory archive image kept while `donotflush` defers the disk write
    /// (`phar->fp = pass.filefp` in zip.c / tar.c / phar.c).
    deferred_image: Option<Rc<Vec<u8>>>,
}

#[derive(Clone)]
pub struct Mount {
    pub target: MountTarget,
    pub is_dir: bool,
}

#[derive(Clone)]
pub enum MountTarget {
    Local(Vec<u8>),
    Archive { path: Vec<u8>, entry: Vec<u8> },
}

impl MountTarget {
    fn join(&self, suffix: &[u8]) -> Self {
        match self {
            Self::Local(path) => Self::Local([path, suffix].concat()),
            Self::Archive { path, entry } => Self::Archive {
                path: path.clone(),
                entry: if entry.is_empty() {
                    suffix.strip_prefix(b"/").unwrap_or(suffix).to_vec()
                } else {
                    [entry, suffix].concat()
                },
            },
        }
    }
}

impl Archive {
    pub fn new(fname: Vec<u8>) -> Archive {
        Archive {
            fname,
            alias: Vec::new(),
            is_temporary_alias: true,
            manifest: Manifest::default(),
            open_entries: HashMap::new(),
            virtual_dirs: HashSet::new(),
            mounts: BTreeMap::new(),
            flags: 0,
            halt_offset: 0,
            version: API_VERSION.to_string(),
            sig_flags: 0,
            signature: None,
            is_zip: false,
            is_tar: false,
            is_data: false,
            is_modified: false,
            is_writeable: false,
            is_brandnew: false,
            donotflush: false,
            metadata: None,
            metadata_val: None,
            min_timestamp: 0,
            max_timestamp: 0,
            ext_len: 0,
            compression: 0,
            backing_file: None,
            deferred_image: None,
        }
    }

    fn open_backing_stream(&mut self, vm: &mut Vm, file: Option<File>) {
        if self.backing_file.is_some()
            || self.is_tar
            || self.is_zip
            || self.compression != 0
            || self.is_brandnew
        {
            return;
        }
        if let Some(file) = file.or_else(|| open_image(&self.fname)) {
            self.backing_file = Some(file);
            // Zend registers the archive's backing stream separately from
            // the entry stream.
            crate::resource::burn_resource_id(vm);
        }
    }

    pub fn find(&self, name: &[u8]) -> Option<&Entry> {
        self.manifest.find(name)
    }

    /// Include deleted entries still held by a `PharFileInfo` (gh17808).
    pub fn find_any(&self, name: &[u8]) -> Option<&Entry> {
        self.manifest.find_any(name)
    }

    pub fn find_mut(&mut self, name: &[u8]) -> Option<&mut Entry> {
        self.manifest
            .iter_mut()
            .find(|e| !e.is_deleted && e.filename == name)
    }

    /// Drop deleted entries that Zend's `phar_entry_can_remove` would free.
    pub fn purge_removable_deleted(&mut self) {
        let open = &self.open_entries;
        self.manifest.retain(|e| {
            if !e.is_deleted {
                return true;
            }
            if !e.can_remove() {
                return true;
            }
            open.get(&e.filename)
                .is_some_and(|handles| handles.strong_count() > 0)
        });
    }

    /// `phar_get_link_location`: resolve a relative link against the entry's
    /// directory, or strip a leading `/` from an absolute one.
    fn link_location(&self, entry: &Entry) -> Option<Vec<u8>> {
        let link = entry.link.as_ref()?;
        if link.first() == Some(&b'/') {
            return Some(link[1..].to_vec());
        }
        match entry.filename.iter().rposition(|&c| c == b'/') {
            Some(i) => {
                let mut out = entry.filename[..i].to_vec();
                out.push(b'/');
                out.extend_from_slice(link);
                Some(out)
            }
            None => Some(link.clone()),
        }
    }

    /// `phar_follow_one_link`.
    fn follow_one_link<'a>(&'a self, entry: &'a Entry) -> Option<&'a Entry> {
        let link = entry.link.as_ref()?;
        if let Some(found) = self.find(link) {
            return Some(found);
        }
        let loc = self.link_location(entry)?;
        self.find(&loc)
    }

    /// `phar_get_link_source`: follow symlink/hardlink chains with Floyd cycle
    /// detection. Returns `None` on a cycle; a non-link entry returns itself.
    pub fn link_source<'a>(&'a self, entry: &'a Entry) -> Option<&'a Entry> {
        if entry.link.is_none() {
            return Some(entry);
        }
        let mut slow = entry;
        let mut fast = entry;
        loop {
            fast = self.follow_one_link(fast)?;
            if fast.link.is_none() {
                return Some(fast);
            }
            fast = self.follow_one_link(fast)?;
            if fast.link.is_none() {
                return Some(fast);
            }
            slow = self.follow_one_link(slow)?;
            if std::ptr::eq(slow, fast) {
                return None;
            }
        }
    }

    /// Entry used for content reads: follow links, falling back to the entry
    /// itself when the chain is broken or circular (phar_object.c:4937-4941).
    pub fn content_entry<'a>(&'a self, entry: &'a Entry) -> &'a Entry {
        self.link_source(entry).unwrap_or(entry)
    }

    pub fn live_entries(&self) -> impl Iterator<Item = &Entry> {
        self.manifest.iter().filter(|e| !e.is_deleted)
    }

    fn mounted_target(&self, name: &[u8]) -> Option<MountTarget> {
        if self.mounts.is_empty() || self.find(name).is_some() || path_is_magic_phar(name) {
            return None;
        }
        let mut prefix = name;
        loop {
            if let Some(mount) = self.mounts.get(prefix)
                && (prefix == name || mount.is_dir)
            {
                return Some(mount.target.join(&name[prefix.len()..]));
            }
            let end = prefix.iter().rposition(|&byte| byte == b'/')?;
            prefix = &prefix[..end];
        }
    }

    /// `phar_add_virtual_dirs`: every directory prefix of `filename`.
    pub fn add_virtual_dirs(&mut self, filename: &[u8]) {
        let mut end = filename.len();
        while let Some(i) = filename[..end].iter().rposition(|&c| c == b'/') {
            if i == 0 {
                break;
            }
            if !self.virtual_dirs.insert(filename[..i].to_vec()) {
                break;
            }
            end = i;
        }
    }
}

pub(crate) fn release_backing_stream(archive: &Rc<RefCell<Archive>>) {
    // The filename map owns one reference. Drop the backing stream when
    // its last user-facing archive object or entry stream is released.
    if Rc::strong_count(archive) == 2
        && let Ok(mut archive) = archive.try_borrow_mut()
    {
        archive.backing_file = None;
    }
}

#[derive(PartialEq, Eq)]
struct ImageVersion {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl ImageVersion {
    fn of(metadata: &std::fs::Metadata) -> Option<Self> {
        metadata.is_file().then(|| Self {
            #[cfg(not(target_os = "wasi"))]
            device: metadata.dev(),
            #[cfg(target_os = "wasi")]
            device: 0,
            #[cfg(not(target_os = "wasi"))]
            inode: metadata.ino(),
            #[cfg(target_os = "wasi")]
            inode: 0,
            size: metadata.len(),
            #[cfg(not(target_os = "wasi"))]
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            #[cfg(target_os = "wasi")]
            modified: crate::platform::unix_time(
                metadata.modified().unwrap_or(std::time::UNIX_EPOCH),
            ),
            #[cfg(not(target_os = "wasi"))]
            changed: (metadata.ctime(), metadata.ctime_nsec()),
            #[cfg(target_os = "wasi")]
            changed: (0, 0),
        })
    }
}

struct CachedImage {
    filename: Vec<u8>,
    compression: u32,
    version: ImageVersion,
    bytes: Rc<Vec<u8>>,
}

/// `PHAR_G(...)`.
#[derive(Default)]
pub struct PharState {
    /// `phar_fname_map`, in insertion order
    pub archives: Vec<Rc<RefCell<Archive>>>,
    runtime_aliases: HashMap<Vec<u8>, std::rc::Weak<RefCell<Archive>>>,
    pub intercepted: bool,
    pub server_variables: u8,
    pub server_global_used: std::cell::Cell<bool>,
    /// Directory of the first archive entry opened for inclusion in this request.
    pub entry_directory: Option<Vec<u8>>,
    /// `phar.readonly` as set at startup (`readonly_orig`)
    pub readonly_orig: bool,
    pub require_hash_orig: bool,
    /// `PHAR_G(require_hash)` for the parsers, which run without a `&Vm`
    pub require_hash: bool,
    /// the VM cwd, refreshed before a lookup by name
    pub cwd: Vec<u8>,
    stream_image: Option<CachedImage>,
}

impl PharState {
    pub(crate) fn has_mounts(&self) -> bool {
        self.archives.iter().any(|a| !a.borrow().mounts.is_empty())
    }

    fn stream_image(&mut self, archive: &Archive) -> Result<Rc<Vec<u8>>, String> {
        // A deferred flush keeps the rebuilt bytes in-memory until stopBuffering
        // writes them (zip.c:1513 — `phar->fp = pass.filefp`).
        if let Some(bytes) = &archive.deferred_image {
            return Ok(bytes.clone());
        }
        let metadata = match &archive.backing_file {
            Some(file) => file.metadata(),
            None => std::fs::metadata(std::ffi::OsStr::new(&bytes_to_str(&archive.fname))),
        };
        let version = metadata
            .ok()
            .and_then(|metadata| ImageVersion::of(&metadata));
        if let Some(version) = &version
            && let Some(image) = &self.stream_image
            && image.filename == archive.fname
            && image.compression == archive.compression
            && image.version == *version
        {
            return Ok(image.bytes.clone());
        }

        let bytes = Rc::new(match &archive.backing_file {
            Some(file) => read_open_image(file).unwrap_or_default(),
            None => {
                // `phar_open_archive_fp`: reopen by name after delref closed the
                // fp. A missing file is a hard error for stub includes (bug77432),
                // but a brand-new archive has no path yet (create_path_error).
                match try_archive_image(&archive.fname, archive.compression)? {
                    Some(raw) => raw,
                    None if archive.is_brandnew => Vec::new(),
                    None => {
                        return Err(format!(
                            "phar error: could not reopen phar \"{}\"",
                            String::from_utf8_lossy(&archive.fname)
                        ));
                    }
                }
            }
        });
        self.stream_image = version
            .filter(|_| !bytes.is_empty())
            .map(|version| CachedImage {
                filename: archive.fname.clone(),
                compression: archive.compression,
                version,
                bytes: bytes.clone(),
            });
        Ok(bytes)
    }

    fn prime_stream_image(
        &mut self,
        archive: &Archive,
        bytes: Vec<u8>,
        version: Option<ImageVersion>,
    ) {
        if archive.compression == 0
            && let Some(version) = version
        {
            self.stream_image = Some(CachedImage {
                filename: archive.fname.clone(),
                compression: archive.compression,
                version,
                bytes: Rc::new(bytes),
            });
        }
    }

    pub fn lookup_fname(&self, fname: &[u8]) -> Option<Rc<RefCell<Archive>>> {
        self.archives
            .iter()
            .find(|a| a.borrow().fname == fname)
            .cloned()
    }

    pub fn lookup_alias(&self, alias: &[u8]) -> Option<Rc<RefCell<Archive>>> {
        self.archives
            .iter()
            .find(|a| !a.borrow().alias.is_empty() && a.borrow().alias == alias)
            .cloned()
            .or_else(|| {
                let archive = self.runtime_aliases.get(alias)?.upgrade()?;
                self.archives
                    .iter()
                    .any(|a| Rc::ptr_eq(a, &archive))
                    .then_some(archive)
            })
    }

    fn register_runtime_alias(
        &mut self,
        archive: &Rc<RefCell<Archive>>,
        alias: &[u8],
    ) -> Result<(), String> {
        let entry = archive.borrow();
        if !entry.is_temporary_alias && entry.alias != alias {
            return Err(alias_taken(alias, &entry.fname, &entry.fname));
        }
        if let Some(existing) = self.lookup_alias(alias)
            && !Rc::ptr_eq(&existing, archive)
        {
            return Err(alias_taken(alias, &existing.borrow().fname, &entry.fname));
        }
        self.runtime_aliases
            .insert(alias.to_vec(), Rc::downgrade(archive));
        Ok(())
    }

    /// `phar_get_archive`: by filename, then by alias, then by realpath.
    pub fn get(&self, name: &[u8]) -> Option<Rc<RefCell<Archive>>> {
        if let Some(a) = self.lookup_fname(name) {
            return Some(a);
        }
        if let Some(a) = self.lookup_alias(name) {
            return Some(a);
        }
        let full = crate::builtins::fs::abs_path_from(&self.cwd, name);
        if let Some(a) = self.lookup_fname(&full) {
            return Some(a);
        }
        // `expand_filepath` resolves symlinks (`/tmp` on macOS is
        // `/private/tmp`), which is how a phar found by one name answers to
        // the other
        use crate::platform::OsStrExt;
        let canon = std::fs::canonicalize(std::ffi::OsStr::from_bytes(&full)).ok()?;
        self.lookup_fname(canon.as_os_str().as_bytes())
    }

    pub fn insert(&mut self, a: Rc<RefCell<Archive>>) {
        self.archives
            .retain(|x| x.borrow().fname != a.borrow().fname);
        self.archives.push(a);
    }
}

// ---- INI ---------------------------------------------------------------------------------

/// `PHP_INI_BEGIN` in phar.c:185.
pub static INI_ENTRIES: &[(&str, &str)] = &[
    ("phar.readonly", "1"),
    ("phar.require_hash", "1"),
    ("phar.cache_list", ""),
];

pub fn is_system_ini(n: &[u8]) -> bool {
    n == b"phar.cache_list"
}

/// `phar.readonly` is on unless the INI says otherwise.
pub fn readonly(vm: &Vm) -> bool {
    vm.ini_on(b"phar.readonly")
}

pub fn require_hash(vm: &Vm) -> bool {
    vm.ini_on(b"phar.require_hash")
}

#[derive(Clone, Copy)]
pub struct Capabilities {
    zlib: bool,
    bz2: bool,
}

impl Capabilities {
    fn of(vm: &Vm) -> Self {
        Self {
            zlib: zlib_loaded(vm),
            bz2: bz2_loaded(vm),
        }
    }

    pub(super) fn missing_entry(self, flags: u32) -> Option<&'static str> {
        match flags & PHAR_ENT_COMPRESSION_MASK {
            PHAR_ENT_COMPRESSED_GZ if !self.zlib => Some("zlib"),
            PHAR_ENT_COMPRESSED_BZ2 if !self.bz2 => Some("bzip2"),
            _ => None,
        }
    }
}

pub fn zlib_loaded(vm: &Vm) -> bool {
    vm.extension_registry().builtin_enabled(b"zlib")
}

pub fn bz2_loaded(vm: &Vm) -> bool {
    vm.extension_registry().builtin_enabled(b"bz2")
}

pub fn openssl_loaded(vm: &Vm) -> bool {
    vm.extension_registry().builtin_enabled(b"openssl")
}

// ---- little-endian helpers ---------------------------------------------------------------

pub(crate) fn get32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

pub(crate) fn put32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

// ---- phar_path_check ---------------------------------------------------------------------

/// `phar_path_check` (phar_path_check.re): the first illegal construct, as the
/// `.re` scanner reports it. On success, returns the accepted length: a `?`
/// truncates the path (`pcr_use_query`), matching util.c's shortened `*len`.
pub fn path_check(path: &[u8]) -> Result<usize, &'static str> {
    if path == b"." {
        return Err("current directory reference");
    }
    if path == b".." {
        return Err("upper directory reference");
    }
    let mut i = 0;
    while i < path.len() {
        let c = path[i];
        // "//" / "/.." EOS / "/." EOS
        if c == b'/' {
            let next = path.get(i + 1).copied();
            if next == Some(b'/') {
                return Err("double slash");
            }
            let at_eos = |j: usize| matches!(path.get(j), None | Some(b'/'));
            if next == Some(b'.') && path.get(i + 2) == Some(&b'.') && at_eos(i + 3) {
                return Err("upper directory reference");
            }
            if next == Some(b'.') && at_eos(i + 2) {
                return Err("current directory reference");
            }
        }
        match c {
            b'\\' => return Err("back-slash"),
            b'*' => return Err("star"),
            // `?` ends the entry name; bytes after it are a query string.
            b'?' => return Ok(i),
            0 => {
                // END: a trailing '/' is consumed by the scanner
                return Ok(i);
            }
            _ => {}
        }
        // UTF8: every byte of a well-formed sequence is skipped; the scanner
        // treats a lone 0x1A-0x7F byte as valid, and anything else is illegal
        if (0x1A..=0x7F).contains(&c) {
            i += 1;
            continue;
        }
        match utf8_len(path, i) {
            Some(n) => i += n,
            None => return Err("illegal character"),
        }
    }
    Ok(path.len())
}

/// Accepted entry path after `phar_path_check` (query/`?` truncated).
pub fn checked_path(path: &[u8]) -> Result<&[u8], &'static str> {
    path_check(path).map(|n| &path[..n])
}

/// Length of a well-formed UTF-8 sequence starting at `i` (the `.re` UTF8
/// productions), or None when the byte cannot start one.
fn utf8_len(b: &[u8], i: usize) -> Option<usize> {
    let c = b[i];
    let cont = |j: usize| b.get(j).is_some_and(|&x| (0x80..=0xBF).contains(&x));
    match c {
        0xC2..=0xDF if cont(i + 1) => Some(2),
        0xE0 if b.get(i + 1).is_some_and(|&x| (0xA0..=0xBF).contains(&x)) && cont(i + 2) => Some(3),
        0xE1..=0xEC if cont(i + 1) && cont(i + 2) => Some(3),
        0xED if b.get(i + 1).is_some_and(|&x| (0x80..=0x9F).contains(&x)) && cont(i + 2) => Some(3),
        0xEE..=0xEF if cont(i + 1) && cont(i + 2) => Some(3),
        0xF0 if b.get(i + 1).is_some_and(|&x| (0x90..=0xBF).contains(&x))
            && cont(i + 2)
            && cont(i + 3) =>
        {
            Some(4)
        }
        0xF1..=0xF3 if cont(i + 1) && cont(i + 2) && cont(i + 3) => Some(4),
        0xF4 if b.get(i + 1).is_some_and(|&x| (0x80..=0x8F).contains(&x))
            && cont(i + 2)
            && cont(i + 3) =>
        {
            Some(4)
        }
        _ => None,
    }
}

/// `phar_path_is_magic_phar_ex` (phar_internal.h:385): `.phar` as the first
/// path segment. A following `\` counts like `/`.
pub fn path_is_magic_phar(path: &[u8]) -> bool {
    let p = if path.first() == Some(&b'/') {
        &path[1..]
    } else {
        path
    };
    if !p.starts_with(b".phar") {
        return false;
    }
    matches!(p.get(5), None | Some(b'/') | Some(b'\\'))
}

// ---- signatures ---------------------------------------------------------------------------

pub fn signature_hex(d: &[u8]) -> Vec<u8> {
    hex_upper(d)
}

fn hex_upper(d: &[u8]) -> Vec<u8> {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = Vec::with_capacity(d.len() * 2);
    for &b in d {
        out.push(HEX[(b >> 4) as usize]);
        out.push(HEX[(b & 0xF) as usize]);
    }
    out
}

pub fn sig_name(flags: u32) -> String {
    match flags {
        PHAR_SIG_MD5 => "MD5".into(),
        PHAR_SIG_SHA1 => "SHA-1".into(),
        PHAR_SIG_SHA256 => "SHA-256".into(),
        PHAR_SIG_SHA512 => "SHA-512".into(),
        PHAR_SIG_OPENSSL => "OpenSSL".into(),
        PHAR_SIG_OPENSSL_SHA256 => "OpenSSL_SHA256".into(),
        PHAR_SIG_OPENSSL_SHA512 => "OpenSSL_SHA512".into(),
        n => format!("Unknown ({n})"),
    }
}

/// Digest algorithm for an OpenSSL phar signature flag.
#[cfg(feature = "ext-openssl")]
fn openssl_md(flags: u32) -> Option<&'static str> {
    match flags {
        PHAR_SIG_OPENSSL => Some("SHA1"),
        PHAR_SIG_OPENSSL_SHA256 => Some("SHA256"),
        PHAR_SIG_OPENSSL_SHA512 => Some("SHA512"),
        _ => None,
    }
}

/// `PHAR_G(openssl_privatekey)` for `phar_create_signature`.
pub fn set_openssl_privatekey(key: Option<Vec<u8>>) {
    OPENSSL_PRIVATEKEY.with(|c| *c.borrow_mut() = key);
}

fn openssl_privatekey() -> Option<Vec<u8>> {
    OPENSSL_PRIVATEKEY.with(|c| c.borrow().clone())
}

#[cfg(feature = "ext-openssl")]
fn openssl_sign_bytes(flags: u32, data: &[u8], key_pem: &[u8]) -> Result<Vec<u8>, String> {
    use openssl::hash::MessageDigest;
    use openssl::pkey::PKey;
    use openssl::sign::Signer;
    let md_name = openssl_md(flags).ok_or_else(|| "unable to process private key".to_string())?;
    let md = MessageDigest::from_name(md_name)
        .ok_or_else(|| "unable to process private key".to_string())?;
    let pkey = PKey::private_key_from_pem(key_pem)
        .map_err(|_| "unable to process private key".to_string())?;
    let mut signer =
        Signer::new(md, &pkey).map_err(|_| "unable to process private key".to_string())?;
    signer
        .update(data)
        .map_err(|_| "unable to process private key".to_string())?;
    signer
        .sign_to_vec()
        .map_err(|_| "unable to process private key".to_string())
}

#[cfg(not(feature = "ext-openssl"))]
fn openssl_sign_bytes(_flags: u32, _data: &[u8], _key_pem: &[u8]) -> Result<Vec<u8>, String> {
    Err("unable to process private key".into())
}

#[cfg(feature = "ext-openssl")]
fn openssl_verify_bytes(flags: u32, data: &[u8], sig: &[u8], pub_pem: &[u8]) -> Result<(), String> {
    use openssl::hash::MessageDigest;
    use openssl::pkey::PKey;
    use openssl::sign::Verifier;
    let md_name =
        openssl_md(flags).ok_or_else(|| "openssl signature could not be verified".to_string())?;
    let md = MessageDigest::from_name(md_name)
        .ok_or_else(|| "openssl signature could not be verified".to_string())?;
    let pkey = PKey::public_key_from_pem(pub_pem)
        .map_err(|_| "openssl signature could not be processed".to_string())?;
    let mut verifier = Verifier::new(md, &pkey)
        .map_err(|_| "openssl signature could not be verified".to_string())?;
    verifier
        .update(data)
        .map_err(|_| "openssl signature could not be verified".to_string())?;
    match verifier.verify(sig) {
        Ok(true) => Ok(()),
        _ => Err("openssl signature could not be verified".into()),
    }
}

#[cfg(not(feature = "ext-openssl"))]
fn openssl_verify_bytes(
    _flags: u32,
    _data: &[u8],
    _sig: &[u8],
    _pub_pem: &[u8],
) -> Result<(), String> {
    Err("openssl not loaded".into())
}

/// Load `fname.pubkey` for OpenSSL verification (`phar_verify_signature`).
fn read_pubkey(fname: &[u8]) -> Result<Vec<u8>, String> {
    let mut path = fname.to_vec();
    path.extend_from_slice(b".pubkey");
    match std::fs::read(bytes_to_str(&path)) {
        Ok(buf) if !buf.is_empty() => Ok(buf),
        _ => Err("openssl public key could not be read".into()),
    }
}

/// `phar_create_signature`: the raw digest/signature for `sig_flags`.
pub fn create_signature(flags: u32, data: &[u8]) -> Result<Vec<u8>, String> {
    match flags {
        PHAR_SIG_MD5 => Ok(crate::builtins::hash::md5_digest(data).to_vec()),
        PHAR_SIG_SHA1 => Ok(crate::builtins::hash::sha1_digest(data).to_vec()),
        PHAR_SIG_SHA512 => {
            use sha2::Digest;
            Ok(sha2::Sha512::digest(data).to_vec())
        }
        PHAR_SIG_OPENSSL | PHAR_SIG_OPENSSL_SHA256 | PHAR_SIG_OPENSSL_SHA512 => {
            let key = openssl_privatekey().unwrap_or_default();
            if key.is_empty() {
                return Err("unable to process private key".into());
            }
            openssl_sign_bytes(flags, data, &key)
        }
        // the default arm re-tags SHA-256, as phar_create_signature does
        _ => {
            use sha2::Digest;
            Ok(sha2::Sha256::digest(data).to_vec())
        }
    }
}

/// `phar_verify_signature`: verify `sig` over the first `end_of_phar` bytes.
pub fn verify_signature(
    flags: u32,
    all: &[u8],
    end_of_phar: usize,
    sig: &[u8],
    fname: &[u8],
) -> Result<Vec<u8>, String> {
    let body = &all[..end_of_phar.min(all.len())];
    match flags {
        PHAR_SIG_OPENSSL | PHAR_SIG_OPENSSL_SHA256 | PHAR_SIG_OPENSSL_SHA512 => {
            let pubkey = read_pubkey(fname)?;
            openssl_verify_bytes(flags, body, sig, &pubkey)?;
            return Ok(hex_upper(sig));
        }
        _ => {}
    }
    let digest = match flags {
        PHAR_SIG_MD5 => crate::builtins::hash::md5_digest(body).to_vec(),
        PHAR_SIG_SHA1 => crate::builtins::hash::sha1_digest(body).to_vec(),
        PHAR_SIG_SHA256 => {
            use sha2::Digest;
            sha2::Sha256::digest(body).to_vec()
        }
        PHAR_SIG_SHA512 => {
            use sha2::Digest;
            sha2::Sha512::digest(body).to_vec()
        }
        _ => return Err("broken or unsupported signature".into()),
    };
    if sig.len() < digest.len() || sig[..digest.len()] != digest[..] {
        return Err("broken signature".into());
    }
    Ok(hex_upper(&digest))
}

// ---- parsing ------------------------------------------------------------------------------

/// The `phar "<fname>" <msg>` shape the signature diagnostics use
/// (phar.c:861-1041).
fn err(fname: &[u8], msg: &str) -> String {
    format!("phar \"{}\" {msg}", String::from_utf8_lossy(fname))
}

/// `MAPPHAR_FAIL`'s manifest-corruption shape, which carries no
/// `phar error: ` prefix: `internal corruption of phar "<fname>" (<why>)`.
fn map_corrupt(fname: &[u8], why: &str) -> String {
    format!(
        "internal corruption of phar \"{}\" ({why})",
        String::from_utf8_lossy(fname)
    )
}

/// `phar_postprocess_file`'s shape:
/// `phar error: internal corruption of phar "<fname>" (<why>)`.
fn corrupt(fname: &[u8], why: &str) -> String {
    format!(
        "phar error: internal corruption of phar \"{}\" ({why})",
        String::from_utf8_lossy(fname)
    )
}

const PHAR_HALT_MARKER: &[u8] = b"__HALT_COMPILER();";

/// `phar_open_from_fp`'s scan for `__HALT_COMPILER();`, then
/// `phar_parse_pharfile`. `fname` is the expanded archive name.
pub fn parse(
    all: &[u8],
    fname: &[u8],
    alias: Option<&[u8]>,
    capabilities: Capabilities,
) -> Result<Archive, String> {
    // phar.c: recursion_count starts at 3; a gzip/bzip quine fails on the
    // third peel with "unable to decompress …" (no "to temporary file").
    // Initial None is only a placeholder until the first decompress write.
    #[allow(unused_assignments)]
    let mut owned: Option<Vec<u8>> = None;
    let mut compression = 0u32;
    let mut recursion = 3u32;
    loop {
        let raw = owned.as_deref().unwrap_or(all);
        if raw.len() < PHAR_HALT_MARKER.len() {
            return Err(map_corrupt(fname, "truncated entry"));
        }
        let gzip = raw.starts_with(&[0x1f, 0x8b, 0x08]);
        let bzip = raw.starts_with(b"BZh");
        if !gzip && !bzip {
            break;
        }
        if recursion == 0 {
            let format = if gzip { "gzipped" } else { "bzipped" };
            return Err(format!(
                "unable to decompress {format} phar archive \"{}\"",
                String::from_utf8_lossy(fname)
            ));
        }
        if (gzip && !capabilities.zlib) || (bzip && !capabilities.bz2) {
            let (format, extension) = if gzip {
                ("gzipped", "zlib")
            } else {
                ("bzipped", "bz2")
            };
            return Err(format!(
                "unable to decompress {format} phar archive \"{}\" to temporary file, enable {extension} extension in php.ini",
                String::from_utf8_lossy(fname)
            ));
        }
        let next = if gzip {
            compression::decompress(compression::Codec::Gzip, raw).ok_or_else(|| {
                format!(
                    "unable to decompress gzipped phar archive \"{}\"",
                    String::from_utf8_lossy(fname)
                )
            })?
        } else {
            compression::decompress(compression::Codec::Bzip2, raw).ok_or_else(|| {
                format!(
                    "unable to decompress bzipped phar archive \"{}\"",
                    String::from_utf8_lossy(fname)
                )
            })?
        };
        compression = if gzip {
            PHAR_FILE_COMPRESSED_GZ
        } else {
            PHAR_FILE_COMPRESSED_BZ2
        };
        recursion -= 1;
        owned = Some(next);
    }
    let raw = owned.as_deref().unwrap_or(all);
    let mut a = if raw.starts_with(b"PK\x03\x04") {
        zipfmt::parse_zipfile(raw, fname, alias, capabilities)?
    } else if raw.len() >= 512 && tar::is_tar(raw, fname) {
        tar::parse_tarfile(raw, fname, alias)?
    } else {
        parse_uncompressed(raw, fname, alias, capabilities)?
    };
    if compression != 0 {
        a.compression = compression;
        // `myphar->flags = compression` (tar.c:293), OR'd into the manifest
        // flags for the phar format (phar.c:845)
        a.flags |= a.compression;
    }
    Ok(a)
}

/// Locate `__HALT_COMPILER();` and parse the manifest that follows.
fn parse_uncompressed(
    all: &[u8],
    fname: &[u8],
    alias: Option<&[u8]>,
    capabilities: Capabilities,
) -> Result<Archive, String> {
    const READ_SIZE: usize = 1024;
    let marker_len = PHAR_HALT_MARKER.len();
    let mut offset = 0usize;
    loop {
        let end = (offset + READ_SIZE).min(all.len());
        let read_len = end - offset;
        if read_len < marker_len {
            return Err(map_corrupt(fname, "truncated entry"));
        }
        // phar_open_from_fp carries one marker's worth of overlap from
        // the previous read so a marker can straddle the read boundary.
        let start = offset.saturating_sub(marker_len);
        if let Some(pos) = find_ci(&all[start..end], PHAR_HALT_MARKER) {
            return parse_pharfile(all, fname, alias, start + pos + marker_len, capabilities);
        }
        if read_len < READ_SIZE {
            return Err(map_corrupt(fname, "__HALT_COMPILER(); not found"));
        }
        offset = end;
    }
}

/// `php_memnistr`.
pub fn find_ci(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    (0..=hay.len() - needle.len()).find(|&i| hay[i..i + needle.len()].eq_ignore_ascii_case(needle))
}

/// `phar_parse_pharfile`.
fn parse_pharfile(
    all: &[u8],
    fname: &[u8],
    alias: Option<&[u8]>,
    halt_offset: usize,
    capabilities: Capabilities,
) -> Result<Archive, String> {
    let mut off = halt_offset;
    if all.len().saturating_sub(off) < 3 {
        return Err(map_corrupt(fname, "truncated manifest at stub end"));
    }
    // " ?>" / " ?>\r" / " ?>\r\n" after the token are part of the stub
    if matches!(all[off], b' ' | b'\n') && all[off + 1] == b'?' && all[off + 2] == b'>' {
        off += 3;
        match all.get(off) {
            None => return Err(map_corrupt(fname, "truncated manifest at stub end")),
            Some(b'\r') => {
                off += 1;
                if all.get(off) != Some(&b'\n') {
                    return Err(map_corrupt(fname, "truncated manifest at stub end"));
                }
                off += 1;
            }
            Some(b'\n') => off += 1,
            Some(_) => {}
        }
    }
    if off + 4 > all.len() {
        return Err(map_corrupt(fname, "truncated manifest at manifest length"));
    }
    // `halt_offset` is the stub's length: the archive's manifest starts there
    let halt = off;
    let manifest_len = get32(all, off) as usize;
    off += 4;
    if manifest_len > 1048576 * 100 {
        return Err(format!(
            "manifest cannot be larger than 100 MB in phar \"{}\"",
            String::from_utf8_lossy(fname)
        ));
    }
    if manifest_len < MANIFEST_FIXED_LEN || off + manifest_len > all.len() {
        return Err(map_corrupt(fname, "truncated manifest header"));
    }
    let manifest = &all[off..off + manifest_len];
    let mut p = 0usize;
    let count = get32(manifest, p);
    p += 4;
    if count == 0 {
        return Err(format!(
            "in phar \"{}\", manifest claims to have zero entries.  Phars must have at least 1 entry",
            String::from_utf8_lossy(fname)
        ));
    }
    let ver = ((manifest[p] as u16) << 8) | manifest[p + 1] as u16;
    p += 2;
    if (ver & PHAR_API_VER_MASK) < PHAR_API_MIN_READ {
        return Err(format!(
            "phar \"{}\" is API version {}.{}.{}, and cannot be processed",
            String::from_utf8_lossy(fname),
            ver >> 12,
            (ver >> 8) & 0xF,
            (ver >> 4) & 0xF
        ));
    }
    let mut manifest_flags = get32(manifest, p);
    p += 4;
    manifest_flags &= !PHAR_ENT_COMPRESSION_MASK;
    manifest_flags &= !PHAR_FILE_COMPRESSION_MASK;

    let end = manifest.len();
    let mut sig_flags = 0u32;
    let mut signature = None;
    if manifest_flags & PHAR_HDR_SIGNATURE != 0 {
        let (sf, sig) = read_signature(all, fname)?;
        sig_flags = sf;
        signature = Some(sig);
    } else if state_require_hash() {
        return Err(err(fname, "does not have a signature"));
    }

    // alias
    if p + 4 > end {
        return Err(map_corrupt(fname, "truncated manifest header"));
    }
    let tmp_len = get32(manifest, p) as usize;
    p += 4;
    if p + tmp_len > end {
        return Err(map_corrupt(fname, "buffer overrun"));
    }
    if manifest_len < MANIFEST_FIXED_LEN + tmp_len {
        return Err(map_corrupt(fname, "truncated manifest header"));
    }
    let mut arch = Archive::new(fname.to_vec());
    arch.flags = manifest_flags;
    arch.sig_flags = sig_flags;
    arch.signature = signature;
    arch.halt_offset = halt as u64;
    if tmp_len != 0 {
        let implicit = &manifest[p..p + tmp_len];
        if let Some(a) = alias
            && !a.is_empty()
            && a != implicit
        {
            return Err(format!(
                "cannot load phar \"{}\" with implicit alias \"{}\" under different alias \"{}\"",
                String::from_utf8_lossy(fname),
                String::from_utf8_lossy(implicit),
                String::from_utf8_lossy(a)
            ));
        }
        arch.alias = implicit.to_vec();
        arch.is_temporary_alias = false;
        p += tmp_len;
    } else if let Some(a) = alias.filter(|a| !a.is_empty()) {
        arch.alias = a.to_vec();
        arch.is_temporary_alias = true;
    } else {
        arch.alias = fname.to_vec();
        arch.is_temporary_alias = true;
    }
    if count as usize > (manifest_len - MANIFEST_FIXED_LEN - tmp_len) / (5 * 4 + 1) {
        return Err(map_corrupt(
            fname,
            "too many manifest entries for size of manifest",
        ));
    }
    // archive metadata
    if p + 4 > end {
        return Err(map_corrupt(fname, "truncated manifest header"));
    }
    let mlen = get32(manifest, p) as usize;
    p += 4;
    if mlen > end.saturating_sub(p) {
        return Err(map_corrupt(fname, "trying to read past buffer end"));
    }
    if mlen > 0 {
        arch.metadata = Some(ZStr::from_slice(&manifest[p..p + mlen]));
    }
    p += mlen;

    // `off` already sits after the 4-byte length field (phar.c's
    // `offset = halt_offset + manifest_len + 4` with halt_offset at the stub)
    let mut offset = off as u64 + manifest_len as u64;
    for idx in 0..count {
        if p + 28 > end {
            return Err(map_corrupt(fname, "truncated manifest entry"));
        }
        let filename_len = get32(manifest, p) as usize;
        p += 4;
        if filename_len == 0 {
            return Err(format!(
                "zero-length filename encountered in phar \"{}\"",
                String::from_utf8_lossy(fname)
            ));
        }
        if filename_len > end.saturating_sub(p).saturating_sub(24) {
            return Err(map_corrupt(fname, "truncated manifest entry"));
        }
        let raw_name = &manifest[p..p + filename_len];
        let is_dir = ver & PHAR_API_VER_MASK >= 0x1110 && raw_name.ends_with(b"/");
        arch.add_virtual_dirs(if is_dir {
            &raw_name[..raw_name.len() - 1]
        } else {
            raw_name
        });
        let mut e = Entry {
            filename: if is_dir {
                raw_name[..raw_name.len() - 1].to_vec()
            } else {
                raw_name.to_vec()
            },
            is_dir,
            is_zip: false,
            is_tar: false,
            ..Entry::default()
        };
        p += filename_len;
        e.uncompressed_filesize = get32(manifest, p);
        e.timestamp = get32(manifest, p + 4);
        e.compressed_filesize = get32(manifest, p + 8);
        e.crc32 = get32(manifest, p + 12);
        e.flags = get32(manifest, p + 16);
        p += 20;
        if is_dir {
            e.flags |= PHAR_ENT_PERM_DEF_DIR;
        }
        let elen = get32(manifest, p) as usize;
        p += 4;
        if elen > end.saturating_sub(p) {
            return Err(map_corrupt(fname, "truncated manifest entry"));
        }
        if elen > 0 {
            e.metadata = Some(ZStr::from_slice(&manifest[p..p + elen]));
        }
        p += elen;
        if idx == 0 {
            arch.min_timestamp = e.timestamp;
            arch.max_timestamp = e.timestamp;
        } else {
            arch.min_timestamp = arch.min_timestamp.min(e.timestamp);
            arch.max_timestamp = arch.max_timestamp.max(e.timestamp);
        }
        e.offset = offset;
        e.header_offset = 0;
        offset += e.compressed_filesize as u64;
        match e.compression() {
            PHAR_ENT_COMPRESSED_GZ => {
                if !capabilities.zlib {
                    return Err(format!(
                        "zlib extension is required for gz compressed .phar file \"{}\"",
                        String::from_utf8_lossy(fname)
                    ));
                }
            }
            PHAR_ENT_COMPRESSED_BZ2 => {
                if !capabilities.bz2 {
                    return Err(format!(
                        "bz2 extension is required for bzip2 compressed .phar file \"{}\"",
                        String::from_utf8_lossy(fname)
                    ));
                }
            }
            _ => {
                if e.uncompressed_filesize != e.compressed_filesize {
                    return Err(map_corrupt(
                        fname,
                        "compressed and uncompressed size does not match for uncompressed entry",
                    ));
                }
            }
        }
        manifest_flags |= e.flags & PHAR_ENT_COMPRESSION_MASK;
        e.is_crc_checked = manifest_flags & PHAR_HDR_SIGNATURE != 0;
        e.inode = inode_of(fname, &e.filename);
        arch.flags = manifest_flags;
        arch.manifest.push(e);
    }
    arch.flags = manifest_flags;
    arch.version = format!("{}.{}.{}", ver >> 12, (ver >> 8) & 0xF, (ver >> 4) & 0xF);
    arch.ext_len = ext_len_of(fname);
    Ok(arch)
}

/// `PHAR_G(require_hash)` as the last `parse` call's VM saw it.
pub(crate) fn state_require_hash() -> bool {
    CURRENT_REQUIRE_HASH.with(|c| c.get())
}

thread_local! {
    /// the `phar.require_hash` value the parsers consult (the VM refreshes it
    /// on every entry point)
    static CURRENT_REQUIRE_HASH: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    /// `PHAR_G(openssl_privatekey)` for the next `phar_create_signature`
    static OPENSSL_PRIVATEKEY: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
}

/// Record the live `phar.require_hash` for the parsers.
pub fn set_require_hash(v: bool) {
    CURRENT_REQUIRE_HASH.with(|c| c.set(v));
}

/// Read the trailing signature block. Returns `(flags, hex digest)`.
fn read_signature(all: &[u8], fname: &[u8]) -> Result<(u32, Vec<u8>), String> {
    let n = all.len();
    if n < 20 || &all[n - 4..] != b"GBMB" {
        return Err(err(fname, "has a broken signature"));
    }
    let sig_flags = get32(all, n - 8);
    let (sig_len, tail) = match sig_flags {
        PHAR_SIG_SHA512 => (64, 8 + 64),
        PHAR_SIG_SHA256 => (32, 8 + 32),
        PHAR_SIG_SHA1 => (20, 8 + 20),
        PHAR_SIG_MD5 => (16, 8 + 16),
        PHAR_SIG_OPENSSL | PHAR_SIG_OPENSSL_SHA256 | PHAR_SIG_OPENSSL_SHA512 => {
            if n < 12 {
                return Err(err(fname, "openssl signature length could not be read"));
            }
            let sl = get32(all, n - 12) as usize;
            (sl, 12 + sl)
        }
        _ => return Err(err(fname, "has a broken or unsupported signature")),
    };
    if n < tail {
        return Err(err(fname, "has a broken signature"));
    }
    let sig = &all[n - tail..n - tail + sig_len];
    let end_of_phar = n - tail;
    let digest = verify_signature(sig_flags, all, end_of_phar, sig, fname).map_err(|e| {
        let prefix = match sig_flags {
            PHAR_SIG_SHA512 => " SHA512 signature could not be verified: ",
            PHAR_SIG_SHA256 => " SHA256 signature could not be verified: ",
            PHAR_SIG_SHA1 => " SHA1 signature could not be verified: ",
            PHAR_SIG_MD5 => " MD5 signature could not be verified: ",
            _ => " openssl signature could not be verified: ",
        };
        format!("phar \"{}\"{prefix}{e}", String::from_utf8_lossy(fname))
    })?;
    Ok((sig_flags, digest))
}

/// `phar_set_inode` (phar_internal.h:413): the low 16 bits of Zend's string
/// hash over `archive +` a `memcpy` from the `zend_string*` object itself
/// (not `ZSTR_VAL`). For a 1-byte name that copies the refcount byte (`1`),
/// which is what 020/021.phpt observe.
pub fn inode_of(fname: &[u8], name: &[u8]) -> u16 {
    // Layout of `zend_string` on 64-bit: gc(8) + h(8) + len(8) + val[].
    let mut header = [0u8; 24];
    header[0] = 1; // refcount
    // IS_STRING type_info low byte; remaining GC bits stay 0 for this probe.
    header[4] = 6;
    let len = name.len() as u64;
    header[16..24].copy_from_slice(&len.to_ne_bytes());
    let total = fname.len().saturating_add(name.len()).min(1024); // MAXPATHLEN
    let mut tmp = Vec::with_capacity(total);
    let take_fname = fname.len().min(total);
    tmp.extend_from_slice(&fname[..take_fname]);
    let remain = total - tmp.len();
    if remain > 0 {
        let from_header = remain.min(header.len());
        tmp.extend_from_slice(&header[..from_header]);
        if remain > from_header {
            // Past the header: bytes come from val[], i.e. the name itself.
            let from_val = remain - from_header;
            tmp.extend_from_slice(&name[..from_val.min(name.len())]);
        }
    }
    zend_hash_func(&tmp) as u16
}

/// `zend_hash_func`: DJBX33A over the bytes (Zend/zend_hash.h:ZEND_HASH_FUNC).
pub fn zend_hash_func(s: &[u8]) -> u64 {
    let mut h: u64 = 5381;
    for &c in s {
        h = h.wrapping_mul(33).wrapping_add(c as u64);
    }
    h
}

/// `mydata->ext_len`: the length of the trailing extension of the basename.
pub fn ext_len_of(fname: &[u8]) -> usize {
    let Some(slash) = fname.iter().rposition(|&c| c == b'/') else {
        return 0;
    };
    let base = &fname[slash..];
    let dot = if base.first() == Some(&b'.') {
        base[1..].iter().position(|&c| c == b'.').map(|i| i + 1)
    } else {
        base.iter().position(|&c| c == b'.')
    };
    match dot {
        Some(i) => fname.len() - (slash + i),
        None => 0,
    }
}

// ---- content ----------------------------------------------------------------------------

/// The uncompressed bytes of `e`, read from `all` when the entry has not been
/// modified in memory.
pub fn entry_content(all: &[u8], e: &Entry, fname: &[u8]) -> Result<Vec<u8>, String> {
    entry_bytes(all, e, fname).map(Cow::into_owned)
}

fn entry_bytes<'a>(all: &'a [u8], e: &'a Entry, fname: &[u8]) -> Result<Cow<'a, [u8]>, String> {
    if let Some(c) = &e.content {
        return Ok(Cow::Borrowed(c));
    }
    if e.is_dir {
        return Ok(Cow::Borrowed(&[]));
    }
    let start = e.offset as usize;
    let ulen = e.uncompressed_filesize as usize;
    // `phar_open_entry_fp` decompresses first and compares the length; the
    // crc32 check (`phar_postprocess_file`) reads `uncompressed_filesize`
    // bytes back out of the entry's stream, so a short archive surfaces as a
    // crc32 mismatch rather than a truncation
    let (out, compressed) = match e.compression() {
        PHAR_ENT_COMPRESSED_GZ | PHAR_ENT_COMPRESSED_BZ2 => {
            let end = start + e.compressed_filesize as usize;
            if end > all.len() {
                return Err(size_mismatch(fname, &e.filename));
            }
            let raw = &all[start..end];
            let out = if e.compression() == PHAR_ENT_COMPRESSED_GZ {
                compression::decompress(compression::Codec::Deflate, raw)
            } else {
                compression::decompress(compression::Codec::Bzip2, raw)
            };
            let out = out.ok_or_else(|| size_mismatch(fname, &e.filename))?;
            if out.len() != ulen {
                return Err(size_mismatch(fname, &e.filename));
            }
            (Cow::Owned(out), true)
        }
        _ => {
            if all.len() < start + ulen {
                return Err(crc_mismatch(fname, &e.filename));
            }
            (Cow::Borrowed(&all[start..start + ulen]), false)
        }
    };
    // a decompressed entry is always checked; a stored one only when the
    // archive has no signature
    if (compressed || !e.is_crc_checked) && (crc32fast::hash(&out) != e.crc32) {
        return Err(crc_mismatch(fname, &e.filename));
    }
    Ok(out)
}

/// `phar_postprocess_file`'s decompressed-length diagnostic.
fn size_mismatch(fname: &[u8], name: &[u8]) -> String {
    corrupt(
        fname,
        &format!(
            "actual filesize mismatch on file \"{}\"",
            String::from_utf8_lossy(name)
        ),
    )
}

/// `phar_postprocess_file`'s checksum diagnostic.
fn crc_mismatch(fname: &[u8], name: &[u8]) -> String {
    corrupt(
        fname,
        &format!(
            "crc32 mismatch on file \"{}\"",
            String::from_utf8_lossy(name)
        ),
    )
}

/// Compress `data` for the entry's flags; returns the stored bytes.
pub(super) fn compress_for(flags: u32, data: &[u8]) -> Result<Vec<u8>, String> {
    let codec = match flags & PHAR_ENT_COMPRESSION_MASK {
        PHAR_ENT_COMPRESSED_GZ => compression::Codec::Deflate,
        PHAR_ENT_COMPRESSED_BZ2 => compression::Codec::Bzip2,
        _ => return Ok(data.to_vec()),
    };
    compression::compress(codec, data)
}

// ---- flushing ---------------------------------------------------------------------------

/// `phar_flush_ex` for the phar format. `all` is the current archive image
/// (used for entries that were not modified). Returns the new image.
pub fn flush_phar(arch: &mut Archive, all: &[u8]) -> Result<Vec<u8>, String> {
    flush_phar_stub(arch, all, None)
}

/// The same, with a replacement stub (`phar_flush_ex`'s `user_stub`).
pub fn flush_phar_stub(
    arch: &mut Archive,
    all: &[u8],
    stub: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    // stub
    if let Some(s) = stub {
        const HALT: &[u8] = b"__HALT_COMPILER();";
        let Some(pos) = find_ci(s, HALT) else {
            return Err(format!(
                "illegal stub for phar \"{}\" (__HALT_COMPILER(); is missing)",
                String::from_utf8_lossy(&arch.fname)
            ));
        };
        out.extend_from_slice(&s[..pos + HALT.len()]);
        out.extend_from_slice(b" ?>\r\n");
    } else if arch.halt_offset > 0 && !arch.is_brandnew && all.len() >= arch.halt_offset as usize {
        out.extend_from_slice(&all[..arch.halt_offset as usize]);
    } else {
        let stub = objects::default_stub(b"index.php", b"index.php");
        out.extend_from_slice(stub.as_bytes());
    }
    arch.halt_offset = out.len() as u64;
    let halt_offset = out.len();

    // Keep empty virtual directories across flush (rmdir.phpt). Tar/zip flush
    // never clears them either; rmdir is what removes a vacated parent.
    // serialize metadata for every live entry
    let mut entries: Vec<&mut Entry> = arch.manifest.iter_mut().filter(|e| !e.is_deleted).collect();
    let mut has_dirs = false;
    let mut global_flags = 0u32;
    for e in entries.iter_mut() {
        if e.is_dir {
            has_dirs = true;
            continue;
        }
        if e.content.is_none() && !e.is_modified {
            global_flags |= e.flags & PHAR_ENT_COMPRESSION_MASK;
            continue;
        }
        let data = match &e.content {
            Some(c) => c.clone(),
            None => entry_content(all, e, &arch.fname)?,
        };
        e.crc32 = crc32fast::hash(&data);
        e.uncompressed_filesize = data.len() as u32;
        let stored = compress_for(e.flags, &data)?;
        e.compressed_filesize = stored.len() as u32;
        e.content = Some(data);
        global_flags |= e.flags & PHAR_ENT_COMPRESSION_MASK;
    }
    global_flags |= PHAR_HDR_SIGNATURE;
    // rebuild virtual dirs over the final manifest
    let names: Vec<Vec<u8>> = arch
        .manifest
        .iter()
        .filter(|e| !e.is_deleted)
        .map(|e| e.filename.clone())
        .collect();
    for n in &names {
        arch.add_virtual_dirs(n);
    }

    let alias = if arch.is_temporary_alias {
        Vec::new()
    } else {
        arch.alias.clone()
    };
    let meta = arch.metadata.as_ref().map(|m| m.as_bytes().to_vec());
    let meta_len = meta.as_ref().map_or(0, |m| m.len());

    // manifest size
    let mut manifest_len = MANIFEST_FIXED_LEN + alias.len() + meta_len;
    for e in arch.manifest.iter().filter(|e| !e.is_deleted) {
        let name_len = e.filename.len() + usize::from(e.is_dir);
        let md = e.metadata.as_ref().map_or(0, |m| m.len());
        // 4 (name length) + name + 24 (the six fixed fields) + metadata
        manifest_len += 4 + name_len + 24 + md;
    }
    // bug #65028 — if the length's low byte is CR/LF, the reader treats it as
    // stub padding; bump the length and append one pad byte after the entries.
    let mut manifest_pad = false;
    if matches!(manifest_len as u32 & 0xff, 0x0d | 0x0a) {
        manifest_len += 1;
        manifest_pad = true;
    }
    let mut manifest = Vec::with_capacity(manifest_len + 4);
    put32(&mut manifest, manifest_len as u32);
    put32(
        &mut manifest,
        arch.manifest.iter().filter(|e| !e.is_deleted).count() as u32,
    );
    let ver = if has_dirs {
        PHAR_API_VERSION
    } else {
        PHAR_API_VERSION_NODIR
    };
    manifest.push((ver >> 8) as u8);
    manifest.push((ver & 0xF0) as u8);
    put32(&mut manifest, global_flags);
    put32(&mut manifest, alias.len() as u32);
    manifest.extend_from_slice(&alias);
    put32(&mut manifest, meta_len as u32);
    if let Some(m) = &meta {
        manifest.extend_from_slice(m);
    }

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0);
    let mut body = Vec::new();
    // `manifest_len` counts the 18-byte fixed header, the alias, the metadata
    // and the entries; the 4-byte length field precedes all of it (phar.c's
    // `offset = halt_offset + manifest_len + 4`)
    let mut data_offset = halt_offset as u64 + manifest_len as u64 + 4;
    for e in arch.manifest.iter_mut().filter(|e| !e.is_deleted) {
        let name_len = e.filename.len() + usize::from(e.is_dir);
        put32(&mut manifest, name_len as u32);
        manifest.extend_from_slice(&e.filename);
        if e.is_dir {
            manifest.push(b'/');
        }
        if !e.is_dir && e.is_modified {
            e.timestamp = now;
        }
        put32(&mut manifest, e.uncompressed_filesize);
        // The native manifest gives a wrapper-created directory an on-disk
        // timestamp even though its in-memory entry still reports zero.
        put32(
            &mut manifest,
            if e.is_dir && e.timestamp == 0 {
                now
            } else {
                e.timestamp
            },
        );
        put32(&mut manifest, e.compressed_filesize);
        put32(&mut manifest, e.crc32);
        put32(&mut manifest, e.flags);
        let md = e.metadata.as_ref().map(|m| m.as_bytes().to_vec());
        put32(&mut manifest, md.as_ref().map_or(0, |m| m.len()) as u32);
        if let Some(m) = &md {
            manifest.extend_from_slice(m);
        }
        // Unmodified entries copy their on-disk span as-is (phar.c:2776/3056)
        // without re-checking CRC — required when the path was overwritten
        // under a cached manifest (gh13833). Modified / in-memory entries are
        // re-encoded. A missing source image cannot seek (bug13786).
        e.header_offset = 0;
        if e.is_dir {
            e.offset = data_offset;
            e.is_modified = false;
            continue;
        }
        if e.content.is_none() && !e.is_modified {
            // Missing oldfile → seek failure (bug13786). An open but shorter
            // replacement (gh13833) still seeks; copy whatever remains without
            // CRC. When the span is valid, also cache uncompressed bytes so a
            // later buffered compress/getContent does not re-read a stale path
            // (phar_copy.phpt).
            if all.is_empty() {
                return Err(format!(
                    "unable to seek to start of file \"{}\" while creating new phar \"{}\"",
                    String::from_utf8_lossy(&e.filename),
                    String::from_utf8_lossy(&arch.fname)
                ));
            }
            if let Ok(data) = entry_content(all, e, &arch.fname) {
                e.content = Some(data);
            }
            let start = e.offset as usize;
            let len = e.compressed_filesize as usize;
            let stored = if start >= all.len() {
                Vec::new()
            } else {
                all[start..(start + len).min(all.len())].to_vec()
            };
            e.offset = data_offset;
            e.is_modified = false;
            data_offset += stored.len() as u64;
            body.extend_from_slice(&stored);
            continue;
        }
        let data = match &e.content {
            Some(c) => c.clone(),
            None => entry_content(all, e, &arch.fname).map_err(|_| {
                format!(
                    "unable to seek to start of file \"{}\" while creating new phar \"{}\"",
                    String::from_utf8_lossy(&e.filename),
                    String::from_utf8_lossy(&arch.fname)
                )
            })?,
        };
        // Keep bytes for a buffered (`donotflush`) flush that discards the
        // image it just built; disk flushes clear content afterwards.
        e.content = Some(data.clone());
        e.offset = data_offset;
        e.is_modified = false;
        let stored = compress_for(e.flags, &data)?;
        e.compressed_filesize = stored.len() as u32;
        data_offset += stored.len() as u64;
        body.extend_from_slice(&stored);
    }
    if manifest_pad {
        manifest.push(0);
    }
    debug_assert_eq!(manifest.len(), manifest_len + 4);
    out.extend_from_slice(&manifest);
    out.extend_from_slice(&body);

    // signature
    if global_flags & PHAR_HDR_SIGNATURE != 0 {
        let flags = if arch.sig_flags == 0 {
            PHAR_SIG_SHA256
        } else {
            arch.sig_flags
        };
        let digest = create_signature(flags, &out)?;
        arch.sig_flags = flags;
        arch.signature = Some(hex_upper(&digest));
        out.extend_from_slice(&digest);
        if matches!(
            flags,
            PHAR_SIG_OPENSSL | PHAR_SIG_OPENSSL_SHA256 | PHAR_SIG_OPENSSL_SHA512
        ) {
            put32(&mut out, digest.len() as u32);
        }
        put32(&mut out, flags);
        out.extend_from_slice(b"GBMB");
    }
    arch.halt_offset = halt_offset as u64;
    // The on-disk manifest only carries entry flags. The live archive also
    // remembers the compression wrapper around that manifest.
    arch.flags = global_flags | arch.compression;
    arch.version = format!("{}.{}.{}", ver >> 12, (ver >> 8) & 0xF, (ver >> 4) & 0xF);
    arch.is_brandnew = false;
    Ok(out)
}

// ---- filenames ---------------------------------------------------------------------------

/// `phar_check_str` + `phar_analyze_path`: does `ext` (the tail of `fname`)
/// name a phar archive? `executable` is 0 for PharData, 1 for Phar, 2 for
/// either.
fn check_str(
    state: &PharState,
    fname: &[u8],
    ext_start: usize,
    ext_len: usize,
    executable: i32,
    for_create: i32,
) -> bool {
    if ext_len >= 50 {
        return false;
    }
    let ext = &fname[ext_start..ext_start + ext_len];
    if executable == 1 {
        let Some(pos) = find(ext, b".phar") else {
            return false;
        };
        // `pos != ext_str && *(pos - 1) == '/'`
        if pos > 0 && ext[pos - 1] == b'/' {
            return false;
        }
        if ext_len - pos < 5 {
            return false;
        }
        let after = &ext[pos + 5..];
        if !(after.is_empty() || after[0] == b'/' || after[0] == b'.') {
            return false;
        }
        return analyze_path(state, fname, ext_start, ext_len, for_create);
    }
    if executable == 0 {
        let phar_match = find(ext, b".phar").is_some_and(|pos| {
            (pos == 0 || ext[pos - 1] != b'/')
                && ext.get(pos + 5).is_none_or(|&c| c == b'/' || c == b'.')
        });
        let one = ext.get(1).is_none_or(|&c| c != b'.' && c != b'/');
        // data phars need only contain a single non-"." and no ".phar"
        if !phar_match && one {
            return analyze_path(state, fname, ext_start, ext_len, for_create);
        }
    } else {
        let one = ext.get(1).is_some_and(|&c| c != b'.' && c != b'/');
        if one {
            return analyze_path(state, fname, ext_start, ext_len, for_create);
        }
    }
    false
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.len() > hay.len() {
        return None;
    }
    (0..=hay.len() - needle.len()).find(|&i| &hay[i..i + needle.len()] == needle)
}

fn analyze_path(
    state: &PharState,
    fname: &[u8],
    ext_start: usize,
    ext_len: usize,
    for_create: i32,
) -> bool {
    // phar_analyze_path expands the name first, so a bare "boo.phar" is
    // tested against the cwd
    let name = crate::builtins::fs::abs_path_from(&state.cwd, &fname[..ext_start + ext_len]);
    let meta = std::fs::metadata(std::ffi::OsStr::new(&bytes_to_str(&name)));
    if let Ok(m) = meta {
        // an existing directory never names an archive
        if m.is_dir() {
            return false;
        }
        return for_create != 1;
    }
    if for_create == 0 {
        return false;
    }
    // creating: the parent must exist and be a directory (phar.c:1897-1901);
    // a plain file at that path (e.g. `foo.phar/.bad`) is not a valid parent
    match name.iter().rposition(|&c| c == b'/') {
        Some(i) => std::fs::metadata(std::ffi::OsStr::new(&bytes_to_str(&name[..i])))
            .map(|m| m.is_dir())
            .unwrap_or(false),
        None => false,
    }
}

fn bytes_to_str(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// `phar_detect_phar_fname_ext` result.
pub struct ExtInfo {
    pub ext_start: usize,
    pub ext_len: isize,
    pub ok: bool,
}

/// `phar_detect_phar_fname_ext`.
pub fn detect_ext(
    state: &PharState,
    fname: &[u8],
    executable: i32,
    for_create: i32,
    is_complete: bool,
) -> ExtInfo {
    let fail = ExtInfo {
        ext_start: 0,
        ext_len: 0,
        ok: false,
    };
    if fname.len() <= 1 {
        return fail;
    }
    // an alias in the first segment
    if let Some(pos) = fname.iter().position(|&c| c == b'/')
        && pos != 0
    {
        if fname[pos - 1] == b':' && pos < fname.len() - 1 && fname[pos + 1] == b'/' {
            return ExtInfo {
                ext_start: 0,
                ext_len: -2,
                ok: false,
            };
        }
        if state.lookup_alias(&fname[..pos]).is_some() {
            return ExtInfo {
                ext_start: pos,
                ext_len: -1,
                ok: false,
            };
        }
    }
    if !state.archives.is_empty() {
        if is_complete {
            if let Some(a) = state.lookup_fname(fname) {
                let al = a.borrow().ext_len;
                return ExtInfo {
                    ext_start: fname.len() - al,
                    ext_len: al as isize,
                    ok: match executable {
                        2 => true,
                        1 => !a.borrow().is_data,
                        0 => a.borrow().is_data,
                        _ => false,
                    },
                };
            }
        } else {
            for a in &state.archives {
                let key = a.borrow().fname.clone();
                if key.len() > fname.len() {
                    continue;
                }
                if fname.starts_with(&key)
                    && (fname.len() == key.len()
                        || fname[key.len()] == b'/'
                        || fname[key.len()] == 0)
                {
                    let al = a.borrow().ext_len;
                    return ExtInfo {
                        ext_start: key.len() - al,
                        ext_len: al as isize,
                        ok: match executable {
                            2 => true,
                            1 => !a.borrow().is_data,
                            0 => a.borrow().is_data,
                            _ => false,
                        },
                    };
                }
            }
        }
    }

    // walk the extensions
    let mut pos = fname[1..].iter().position(|&c| c == b'.').map(|i| i + 1);
    loop {
        let Some(mut p) = pos else { return fail };
        while p != 0 && (fname[p - 1] == b'/' || fname[p - 1] == 0) {
            p = match fname[p + 1..].iter().position(|&c| c == b'.') {
                Some(i) => p + 1 + i,
                None => return fail,
            };
        }
        match fname[p..].iter().position(|&c| c == b'/') {
            None => {
                let ext_len = fname.len() - p;
                return ExtInfo {
                    ext_start: p,
                    ext_len: ext_len as isize,
                    ok: check_str(state, fname, p, ext_len, executable, for_create),
                };
            }
            Some(i) => {
                let ext_len = i;
                if check_str(state, fname, p, ext_len, executable, for_create) {
                    return ExtInfo {
                        ext_start: p,
                        ext_len: ext_len as isize,
                        ok: true,
                    };
                }
                pos = fname[p + 1..]
                    .iter()
                    .position(|&c| c == b'.')
                    .map(|j| p + 1 + j);
                if pos.is_some() {
                    // Zend clears ext_str before the next attempt
                    continue;
                }
                // last attempt failed: keep ext_str so split_fname's caller
                // can tell "invalid url" from "no directory" (phar.c:2147-2159)
                return ExtInfo {
                    ext_start: p,
                    ext_len: ext_len as isize,
                    ok: false,
                };
            }
        }
    }
}

/// `phar_split_fname`: `(archive, internal entry)`.
pub fn split_fname(
    state: &PharState,
    filename: &[u8],
    executable: i32,
    for_create: i32,
) -> Option<(Vec<u8>, Vec<u8>)> {
    let fname = if filename.len() >= 7 && filename[..7].eq_ignore_ascii_case(b"phar://") {
        &filename[7..]
    } else {
        filename
    };
    if fname.contains(&0) || fname.is_empty() {
        return None;
    }
    let info = detect_ext(state, fname, executable, for_create, false);
    // `ext_len == -1` means an alias matched: the whole string is the archive
    let (arch_len, ext_start) = if info.ok {
        (
            (info.ext_start as isize + info.ext_len) as usize,
            info.ext_start,
        )
    } else if info.ext_len == -1 {
        // an alias: the archive name ends where the alias does, and the
        // entry starts at the separator (ext_len was reset to 0)
        (info.ext_start, info.ext_start)
    } else {
        return None;
    };
    let _ = ext_start;
    if arch_len == 0 {
        return None;
    }
    let arch = fname[..arch_len].to_vec();
    // the entry starts *after* the extension (`ext_str + ext_len`)
    let entry_start = arch_len;
    let entry = if entry_start < fname.len() {
        fix_filepath(&fname[entry_start..], false)
    } else {
        b"/".to_vec()
    };
    Some((arch, entry))
}

/// `phar_fix_filepath`: collapse `.` and `..`, always rooted.
pub fn fix_filepath(path: &[u8], use_cwd: bool) -> Vec<u8> {
    let _ = use_cwd;
    let mut out: Vec<Vec<u8>> = Vec::new();
    for seg in path.split(|&c| c == b'/') {
        if seg.is_empty() || seg == b"." {
            continue;
        }
        if seg == b".." {
            out.pop();
            continue;
        }
        out.push(seg.to_vec());
    }
    let mut r = vec![b'/'];
    r.extend_from_slice(&out.join(&b'/'));
    r
}

/// The archive image on disk, or an empty slice when it does not exist.
pub fn read_file(fname: &[u8]) -> Option<Vec<u8>> {
    std::fs::read(std::ffi::OsStr::new(&bytes_to_str(fname))).ok()
}

/// Load a candidate cache image and identify the same open file descriptor
/// before and after reading. A changed image may still be parsed, but it
/// must be read again if an entry is subsequently opened.
fn read_versioned_image(fname: &[u8]) -> Option<(Vec<u8>, Option<ImageVersion>, File)> {
    let file = open_image(fname)?;
    let before = file
        .metadata()
        .ok()
        .and_then(|metadata| ImageVersion::of(&metadata));
    let bytes = read_open_image(&file)?;
    let after = file
        .metadata()
        .ok()
        .and_then(|metadata| ImageVersion::of(&metadata));
    let version = before.filter(|v| after.as_ref() == Some(v) && v.size == bytes.len() as u64);
    Some((bytes, version, file))
}

fn open_image(fname: &[u8]) -> Option<File> {
    File::open(std::ffi::OsStr::new(&bytes_to_str(fname))).ok()
}

fn read_open_image(mut file: &File) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(0)).ok()?;
    // A directory fd opens but cannot be read (EISDIR). Zend still hands the
    // short buffer to the parser, which reports `truncated entry` (gh20732).
    match file.read_to_end(&mut bytes) {
        Ok(_) => Some(bytes),
        Err(_) => Some(Vec::new()),
    }
}

/// The bytes entry offsets refer to. A whole-archive compressed file is
/// decompressed once on open in Zend, so its offsets index this image.
pub fn archive_image(fname: &[u8], compression: u32) -> Result<Vec<u8>, String> {
    match try_archive_image(fname, compression)? {
        Some(raw) => Ok(raw),
        None => Ok(Vec::new()),
    }
}

/// Like `archive_image`, but `None` when the path cannot be opened at all.
pub fn try_archive_image(fname: &[u8], compression: u32) -> Result<Option<Vec<u8>>, String> {
    let Some(raw) = read_file(fname) else {
        return Ok(None);
    };
    let (codec, format) = match compression {
        PHAR_FILE_COMPRESSED_GZ => (compression::Codec::Gzip, "gzipped"),
        PHAR_FILE_COMPRESSED_BZ2 => (compression::Codec::Bzip2, "bzipped"),
        _ => return Ok(Some(raw)),
    };
    compression::decompress(codec, &raw)
        .map(Some)
        .ok_or_else(|| {
            format!(
                "unable to decompress {format} phar archive \"{}\"",
                String::from_utf8_lossy(fname)
            )
        })
}

fn encode_archive_image(image: Vec<u8>, flags: u32) -> Result<Vec<u8>, String> {
    let codec = match flags & PHAR_FILE_COMPRESSION_MASK {
        PHAR_FILE_COMPRESSED_GZ => compression::Codec::Gzip,
        PHAR_FILE_COMPRESSED_BZ2 => compression::Codec::Bzip2,
        _ => return Ok(image),
    };
    compression::compress(codec, &image)
}

/// Write `data` to `fname`.
pub fn write_file(fname: &[u8], data: &[u8]) -> std::io::Result<()> {
    std::fs::write(std::ffi::OsStr::new(&bytes_to_str(fname)), data)
}

/// `PHP_MINIT_FUNCTION(phar)`: record the two INI originals so a runtime
/// `ini_set` cannot turn `phar.readonly` off once it started on.
pub fn register(vm: &mut Vm) {
    let ro = vm.ini_on(b"phar.readonly");
    let rh = vm.ini_on(b"phar.require_hash");
    vm.ext.phar.readonly_orig = ro;
    vm.ext.phar.require_hash_orig = rh;
    vm.ext.phar.require_hash = rh;
    set_require_hash(rh);
}

/// `phar_ini_modify_handler` for `phar.readonly` / `phar.require_hash`: neither
/// can be turned off at runtime when it was on at startup. Readonly also
/// updates every open non-data archive's write bit (`phar_set_writeable_bit`).
pub fn ini_handler(vm: &mut Vm, name: &[u8], value: bool, startup: bool) -> bool {
    let is_readonly = name == b"phar.readonly";
    if startup {
        if is_readonly {
            vm.ext.phar.readonly_orig = value;
        } else {
            vm.ext.phar.require_hash_orig = value;
            vm.ext.phar.require_hash = value;
            set_require_hash(value);
        }
        return true;
    }
    let orig = if is_readonly {
        vm.ext.phar.readonly_orig
    } else {
        vm.ext.phar.require_hash_orig
    };
    if orig && !value {
        return false;
    }
    if is_readonly {
        for a in &vm.ext.phar.archives {
            if !a.borrow().is_data {
                a.borrow_mut().is_writeable = !value;
            }
        }
    } else {
        vm.ext.phar.require_hash = value;
        set_require_hash(value);
    }
    true
}

/// `alias "%s" is already used for archive "%s" cannot be overloaded with "%s"`
fn alias_taken(alias: &[u8], existing: &[u8], fname: &[u8]) -> String {
    format!(
        "alias \"{}\" is already used for archive \"{}\" cannot be overloaded with \"{}\"",
        String::from_utf8_lossy(alias),
        String::from_utf8_lossy(existing),
        String::from_utf8_lossy(fname)
    )
}

/// `phar_free_alias`: drop an unreferenced archive so its alias can be reused.
/// Returns true when the archive was removed from the fname map.
pub(crate) fn free_alias(vm: &mut Vm, archive: &Rc<RefCell<Archive>>) -> bool {
    // Callers pass a lookup clone, so an unreferenced archive is held only by
    // the fname map and that temporary (strong_count == 2). A Phar object or
    // open stream pushes the count to 3+, matching Zend's `phar->refcount`
    // check (util.c:1004).
    if Rc::strong_count(archive) > 2 {
        return false;
    }
    let fname = archive.borrow().fname.clone();
    vm.ext.phar.archives.retain(|x| !Rc::ptr_eq(x, archive));
    vm.ext
        .phar
        .runtime_aliases
        .retain(|_, weak| weak.upgrade().is_some_and(|a| a.borrow().fname != fname));
    true
}

/// Bind `alias` onto an already-open archive, as `phar_get_archive` does when
/// loadPhar/mapPhar reuses a fname-map entry.
fn bind_alias_on_open(
    vm: &mut Vm,
    archive: &Rc<RefCell<Archive>>,
    alias: &[u8],
    fname: &[u8],
) -> Result<(), String> {
    {
        let ar = archive.borrow();
        if !ar.is_temporary_alias && ar.alias != alias {
            return Err(alias_taken(alias, &ar.fname, fname));
        }
    }
    if let Some(existing) = vm.ext.phar.lookup_alias(alias)
        && !Rc::ptr_eq(&existing, archive)
    {
        let existing_fname = existing.borrow().fname.clone();
        // util.c:1076 — free succeeds clears the error but still FAILURE.
        if free_alias(vm, &existing) {
            return Err(String::new());
        }
        return Err(alias_taken(alias, &existing_fname, fname));
    }
    archive.borrow_mut().alias = alias.to_vec();
    archive.borrow_mut().is_temporary_alias = false;
    Ok(())
}

/// phar.c:596 — a cached tar/zip opened as Phar must still carry a stub when
/// `phar.readonly=1`, otherwise stream/dir opens reject it.
fn reject_stubless_readonly(vm: &Vm, a: &Rc<RefCell<Archive>>, shown: &[u8]) -> Result<(), String> {
    if !a.borrow().is_data
        && a.borrow().halt_offset == 0
        && !a.borrow().is_brandnew
        && (a.borrow().is_tar || a.borrow().is_zip)
        && readonly(vm)
        && a.borrow().find(b".phar/stub.php").is_none()
    {
        return Err(format!(
            "'{}' is not a phar archive. Use PharData::__construct() for a standard zip or tar archive",
            String::from_utf8_lossy(shown)
        ));
    }
    Ok(())
}

/// `phar_open_from_filename`: reuse a cached archive, otherwise parse the file.
pub fn open_from_filename(
    vm: &mut Vm,
    fname: &[u8],
    alias: Option<&[u8]>,
) -> Result<Rc<RefCell<Archive>>, String> {
    set_require_hash(vm.ini_on(b"phar.require_hash"));
    let explicit = alias.filter(|a| !a.is_empty());
    // Resolve by the caller's name first so an alias host like
    // `phar://alias.phar/file` still hits `phar_get_archive` before path
    // expansion turns the alias into a cwd-relative file path.
    if let Some(a) = vm.ext.phar.get(fname) {
        // Clone the fname before any nested borrow_mut (bind_alias_on_open);
        // a temporary `a.borrow()` in the call args would live for the whole
        // statement and panic on RefCell reborrow.
        let shown = a.borrow().fname.clone();
        reject_stubless_readonly(vm, &a, &shown)?;
        if let Some(al) = explicit {
            bind_alias_on_open(vm, &a, al, &shown)?;
        }
        return Ok(a);
    }
    // `php_stream_open_wrapper`'s `actual` path (phar.c:1486-1490)
    let expanded =
        crate::builtins::fs::expand_filepath(vm, fname, None).unwrap_or_else(|| fname.to_vec());
    let fname = expanded.as_slice();
    if let Some(a) = vm.ext.phar.get(fname) {
        reject_stubless_readonly(vm, &a, fname)?;
        if let Some(al) = explicit {
            bind_alias_on_open(vm, &a, al, fname)?;
        }
        return Ok(a);
    }
    // An explicit alias already owned by another live archive cannot be
    // overloaded (util.c:1070-1082), even before we parse the new file.
    if let Some(al) = explicit
        && let Some(existing) = vm.ext.phar.lookup_alias(al)
        && existing.borrow().fname != fname
    {
        let existing_fname = existing.borrow().fname.clone();
        if free_alias(vm, &existing) {
            return Err(String::new());
        }
        return Err(alias_taken(al, &existing_fname, fname));
    }
    let Some((all, version, file)) = read_versioned_image(fname) else {
        return Err(format!(
            "unable to open phar for reading \"{}\"",
            String::from_utf8_lossy(fname)
        ));
    };
    let mut a = parse(&all, fname, alias, Capabilities::of(vm))?;
    // Manifest alias (or the explicit one parse applied) may collide too.
    if !a.alias.is_empty()
        && let Some(existing) = vm.ext.phar.lookup_alias(&a.alias)
        && existing.borrow().fname != fname
    {
        let existing_fname = existing.borrow().fname.clone();
        if !free_alias(vm, &existing) {
            let f = String::from_utf8_lossy(fname);
            return Err(match (a.is_tar, a.is_zip) {
                (true, _) => format!(
                    "phar error: Unable to add tar-based phar \"{f}\", alias is already in use"
                ),
                (_, true) => format!(
                    "phar error: Unable to add zip-based phar \"{f}\" with {} alias, alias is already in use",
                    if a.is_temporary_alias {
                        "explicit"
                    } else {
                        "implicit"
                    }
                ),
                _ => format!(
                    "Cannot open archive \"{f}\", alias is already in use by existing archive"
                ),
            });
        }
        let _ = existing_fname;
    }
    a.open_backing_stream(vm, Some(file));
    vm.ext.phar.prime_stream_image(&a, all, version);
    let rc = Rc::new(RefCell::new(a));
    vm.ext.phar.insert(rc.clone());
    Ok(rc)
}

/// Open (or create) an archive for writing, as `phar_open_or_create_filename`.
pub fn open_or_create(
    vm: &mut Vm,
    fname: &[u8],
    alias: Option<&[u8]>,
    is_data: bool,
    report_errors: bool,
) -> Result<Rc<RefCell<Archive>>, String> {
    set_require_hash(vm.ini_on(b"phar.require_hash"));
    let is_executable = if is_data { 0 } else { 1 };
    // detect_ext indexes into the caller's path; keep it for the extension
    // slice below even after we expand for the stored archive name
    let requested = fname;
    let info = detect_ext(&vm.ext.phar, requested, is_executable, 0, true);
    let info = if info.ok {
        info
    } else {
        let create = detect_ext(&vm.ext.phar, requested, is_executable, 1, true);
        if !create.ok {
            return Err(if create.ext_len == -2 {
                format!(
                    "Cannot create a phar archive from a URL like \"{}\". Phar objects can only be created from local files",
                    String::from_utf8_lossy(requested)
                )
            } else {
                format!(
                    "Cannot create phar '{}', file extension (or combination) not recognised or the directory does not exist",
                    String::from_utf8_lossy(requested)
                )
            });
        }
        create
    };
    // `php_stream_open_wrapper`'s `actual` path (phar.c:1486-1490): existing
    // and brand-new archives both store the expanded name in error text.
    let full = crate::builtins::fs::expand_filepath(vm, requested, None)
        .unwrap_or_else(|| requested.to_vec());
    let fname = full.as_slice();
    // `phar_get_archive`'s alias branch: an alias that names a different
    // archive cannot be overloaded (util.c:1071)
    let explicit = alias.filter(|a| !a.is_empty());
    if let Some(ex) = explicit.and_then(|al| vm.ext.phar.lookup_alias(al))
        && ex.borrow().fname != fname
    {
        return Err(alias_taken(explicit.unwrap(), &ex.borrow().fname, fname));
    }
    if let Some(a) = vm.ext.phar.get(fname) {
        // the same archive already open under a different stored alias
        if let Some(al) = explicit {
            let ar = a.borrow();
            if !ar.is_temporary_alias && ar.alias != al {
                return Err(alias_taken(al, &ar.fname, fname));
            }
        }
        let is_data = a.borrow().is_data;
        if is_data && !a.borrow().is_tar && !a.borrow().is_zip {
            return Err(format!(
                "Cannot open '{}' as a PharData object. Use Phar::__construct() for executable archives",
                String::from_utf8_lossy(fname)
            ));
        }
        if readonly(vm) && !is_data && (a.borrow().is_tar || a.borrow().is_zip) {
            let has_stub = a.borrow().find(b".phar/stub.php").is_some();
            if !has_stub {
                return Err(format!(
                    "'{}' is not a phar archive. Use PharData::__construct() for a standard zip or tar archive",
                    String::from_utf8_lossy(fname)
                ));
            }
        }
        if !readonly(vm) || is_data {
            a.borrow_mut().is_writeable = true;
        }
        return Ok(a);
    }
    if let Some((all, version, file)) = read_versioned_image(fname) {
        // Extension intent for `phar_open_or_create_{tar,zip}`: a regular
        // phar sitting under a .tar/.zip name must be refused.
        let ext_start = info.ext_start.min(fname.len());
        let ext_len = (info.ext_len.max(0) as usize).min(fname.len().saturating_sub(ext_start));
        let ext = &fname[ext_start..ext_start + ext_len];
        let ext_has = |c: u8, tail: &[u8]| {
            ext.iter()
                .position(|&x| x == c)
                .is_some_and(|i| ext.len() - i >= 3 && &ext[i + 1..i + 3] == tail)
        };
        let wants_zip = ext_has(b'z', b"ip");
        let wants_tar = !wants_zip && ext_has(b't', b"ar");
        return match parse(&all, fname, alias, Capabilities::of(vm)) {
            Ok(mut a) => {
                if wants_zip && !a.is_zip {
                    return Err(format!(
                        "phar zip error: phar \"{}\" already exists as a regular phar and must be deleted from disk prior to creating as a zip-based phar",
                        String::from_utf8_lossy(fname)
                    ));
                }
                if wants_tar && !a.is_tar {
                    return Err(format!(
                        "phar tar error: \"{}\" already exists as a regular phar and must be deleted from disk prior to creating as a tar-based phar",
                        String::from_utf8_lossy(fname)
                    ));
                }
                // `phar_open_from_fp` cannot take an alias another live archive
                // already answers to (phar.c:1292)
                if let Some(ex) = vm.ext.phar.lookup_alias(&a.alias)
                    && ex.borrow().fname != fname
                {
                    // zip.c: "implicit" = alias from `.phar/alias.txt`,
                    // "explicit" = constructor/loadPhar alias argument.
                    let kind = if a.is_temporary_alias {
                        "explicit"
                    } else {
                        "implicit"
                    };
                    if !free_alias(vm, &ex) {
                        let f = String::from_utf8_lossy(fname);
                        return Err(match (a.is_tar, a.is_zip) {
                            (true, _) => format!(
                                "phar error: Unable to add tar-based phar \"{f}\", alias is already in use"
                            ),
                            (_, true) => format!(
                                "phar error: Unable to add zip-based phar \"{f}\" with {kind} alias, alias is already in use"
                            ),
                            _ => format!(
                                "Cannot open archive \"{f}\", alias is already in use by existing archive"
                            ),
                        });
                    }
                }
                // tar.c / zip.c `phar_open_or_create_*`: the caller's
                // is_data flag overwrites the stub-derived value so a Phar
                // can open a stubless .phar.tar and fail later in the SPL
                // directory constructor (phar_object.c:1239 mirrors this).
                if a.is_tar || a.is_zip {
                    a.is_data = is_data;
                }
                a.open_backing_stream(vm, Some(file));
                vm.ext.phar.prime_stream_image(&a, all, version);
                let rc = Rc::new(RefCell::new(a));
                vm.ext.phar.insert(rc.clone());
                if rc.borrow().is_data || !readonly(vm) {
                    rc.borrow_mut().is_writeable = true;
                }
                Ok(rc)
            }
            Err(e) => Err(e),
        };
    }
    if readonly(vm) && !is_data {
        if report_errors {
            return Err(format!(
                "creating archive \"{}\" disabled by the php.ini setting phar.readonly",
                String::from_utf8_lossy(fname)
            ));
        }
        return Err(String::new());
    }
    // brand new archive
    let mut a = Archive::new(full.clone());
    a.is_writeable = true;
    a.is_brandnew = true;
    a.ext_len = ext_len_of(&full);
    // the extension picks the container, as phar_open_or_create_filename does;
    // detect_ext indexes into the pre-expansion name, so map through `full`
    // when the caller's relative path was expanded above
    let ext_start = info.ext_start.min(full.len());
    let ext_len = (info.ext_len.max(0) as usize).min(full.len().saturating_sub(ext_start));
    let ext = &full[ext_start..ext_start + ext_len];
    let ext_has = |c: u8, tail: &[u8]| {
        ext.iter()
            .position(|&x| x == c)
            .is_some_and(|i| ext.len() - i >= 3 && &ext[i + 1..i + 3] == tail)
    };
    a.is_zip = ext_has(b'z', b"ip");
    a.is_tar = !a.is_zip && ext_has(b't', b"ar");
    if is_data {
        a.is_data = true;
        // no extension match still means tar, not the phar format
        a.is_tar |= !a.is_zip;
        a.alias = Vec::new();
        a.is_temporary_alias = true;
    } else {
        a.alias = alias.map(|x| x.to_vec()).unwrap_or_else(|| full.clone());
        a.is_temporary_alias = alias.is_none();
        if let Some(al) = alias.filter(|a| !a.is_empty())
            && let Some(ex) = vm.ext.phar.lookup_alias(al)
        {
            let ex_fname = ex.borrow().fname.clone();
            return Err(alias_taken(al, &ex_fname, &full));
        }
    }
    let rc = Rc::new(RefCell::new(a));
    vm.ext.phar.insert(rc.clone());
    Ok(rc)
}

/// Write the archive back to disk (`phar_flush`).
pub fn flush(vm: &mut Vm, a: &Rc<RefCell<Archive>>) -> Result<(), String> {
    // Brand-new archives with no live entries must not hit the disk
    // (test_unset.phpt): setAlias/setMetadata alone stay in-memory until
    // something actually adds a file, matching Zend's deferred create.
    {
        let arch = a.borrow();
        if arch.is_brandnew && arch.live_entries().next().is_none() {
            return Ok(());
        }
    }
    let (fname, compression, deferred) = {
        let arch = a.borrow();
        (
            arch.fname.clone(),
            arch.compression,
            arch.deferred_image.clone(),
        )
    };
    // Prefer the deferred in-memory image as the rebuild source when one
    // exists (Zend's `phar->fp` after a buffered flush). Otherwise reopen the
    // path like `phar_flush`'s `oldfile`; a missing file yields an empty
    // buffer so entry copy reports seek/copy errors (bug13786 / gh24531).
    let existing = match deferred {
        Some(bytes) => (*bytes).clone(),
        None => try_archive_image(&fname, compression)?.unwrap_or_default(),
    };
    let out = {
        let mut arch = a.borrow_mut();
        let built = if arch.is_zip {
            zipfmt::flush_zip(&mut arch, &existing).map_err(|err| {
                if err.contains("unable to copy contents of file")
                    || err.contains("unable to seek to start of file")
                {
                    format!(
                        "phar zip flush of \"{}\" failed: {err}",
                        String::from_utf8_lossy(&fname)
                    )
                } else {
                    err
                }
            })?
        } else if arch.is_tar {
            tar::flush_tar(&mut arch, &existing)?
        } else {
            flush_phar(&mut arch, &existing)?
        };
        arch.purge_removable_deleted();
        built
    };
    if a.borrow().donotflush {
        // Defer the disk write and keep the uncompressed rebuilt image for
        // later reads / includes (zip.c:1513-1515).
        a.borrow_mut().deferred_image = Some(Rc::new(out));
        a.borrow_mut().is_brandnew = false;
        return Ok(());
    }
    let out = encode_archive_image(out, compression)?;
    a.borrow_mut().deferred_image = None;
    // `phar->is_modified` is never cleared by `phar_flush`, so `getModified()`
    // keeps reporting true for the rest of the request
    write_file(&fname, &out)
        .map_err(|e| format!("unable to open new phar \"{}\" for writing", e))?;
    // Match Zend's post-flush `fp_type = PHAR_FP`: drop retained entry buffers
    // so a later flush must read through the archive image (bug13786).
    for entry in a.borrow_mut().manifest.iter_mut() {
        entry.content = None;
    }
    // Invalidate any stale on-disk stream cache for this archive.
    if vm
        .ext
        .phar
        .stream_image
        .as_ref()
        .is_some_and(|image| image.filename == fname)
    {
        vm.ext.phar.stream_image = None;
    }
    // Re-open the backing fd on the file we just wrote (classic phars only).
    if let Ok(mut arch) = a.try_borrow_mut() {
        arch.backing_file = None;
        arch.open_backing_stream(vm, open_image(&fname));
    }
    Ok(())
}
