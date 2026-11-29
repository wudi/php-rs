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
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::rc::Rc;

use crate::vm::Vm;
use crate::zval::ZStr;

mod compression;
pub mod objects;
pub mod stream;
pub mod tar;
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
    /// new or modified contents (always uncompressed)
    pub content: Option<Vec<u8>>,
    /// tar symlink target, when the entry is a link
    pub link: Option<Vec<u8>>,
}

impl Entry {
    pub fn compression(&self) -> u32 {
        self.flags & PHAR_ENT_COMPRESSION_MASK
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
    /// `alias` was given or stored, not just copied from `fname`; Zend's
    /// `getAlias` compares pointers and only reports the former
    pub alias_explicit: bool,
    pub manifest: Manifest,
    pub virtual_dirs: HashSet<Vec<u8>>,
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
    pub min_timestamp: u32,
    pub max_timestamp: u32,
    pub ext_len: usize,
    /// whole-file compression (`PHAR_FILE_COMPRESSED_*`)
    pub compression: u32,
    /// The native PHAR's open file, which may outlive a rename of its path.
    backing_file: Option<File>,
}

impl Archive {
    pub fn new(fname: Vec<u8>) -> Archive {
        Archive {
            fname,
            alias: Vec::new(),
            is_temporary_alias: true,
            alias_explicit: false,
            manifest: Manifest::default(),
            virtual_dirs: HashSet::new(),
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
            min_timestamp: 0,
            max_timestamp: 0,
            ext_len: 0,
            compression: 0,
            backing_file: None,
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

    pub fn find_mut(&mut self, name: &[u8]) -> Option<&mut Entry> {
        self.manifest
            .iter_mut()
            .find(|e| !e.is_deleted && e.filename == name)
    }

    pub fn live_entries(&self) -> impl Iterator<Item = &Entry> {
        self.manifest.iter().filter(|e| !e.is_deleted)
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
            device: metadata.dev(),
            inode: metadata.ino(),
            size: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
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
    fn stream_image(&mut self, archive: &Archive) -> Result<Rc<Vec<u8>>, String> {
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
            None => archive_image(&archive.fname, archive.compression)?,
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
        use std::os::unix::ffi::OsStrExt;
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
/// `.re` scanner reports it.
pub fn path_check(path: &[u8]) -> Result<(), &'static str> {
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
            b'?' => return Ok(()),
            0 => {
                // END: a trailing '/' is consumed by the scanner
                return Ok(());
            }
            _ => {}
        }
        // UTF8: every byte of a well-formed sequence is skipped; the scanner
        // treats a lone 0x1A-0x7F byte as valid, and anything else is illegal
        if c >= 0x1A && c <= 0x7F {
            i += 1;
            continue;
        }
        match utf8_len(path, i) {
            Some(n) => i += n,
            None => return Err("illegal character"),
        }
    }
    Ok(())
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
/// path segment.
pub fn path_is_magic_phar(path: &[u8]) -> bool {
    let p = if path.first() == Some(&b'/') {
        &path[1..]
    } else {
        path
    };
    if !p.starts_with(b".phar") {
        return false;
    }
    match p.get(5) {
        None => true,
        Some(b'/') => true,
        _ => false,
    }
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

/// `phar_create_signature`: the raw digest for `sig_flags`, or an error string.
pub fn create_signature(flags: u32, data: &[u8]) -> Result<Vec<u8>, String> {
    match flags {
        PHAR_SIG_MD5 => Ok(crate::builtins::hash::md5_digest(data).to_vec()),
        PHAR_SIG_SHA1 => Ok(crate::builtins::hash::sha1_digest(data).to_vec()),
        PHAR_SIG_SHA512 => {
            use sha2::Digest;
            Ok(sha2::Sha512::digest(data).to_vec())
        }
        // the default arm re-tags SHA-256, as phar_create_signature does
        PHAR_SIG_OPENSSL | PHAR_SIG_OPENSSL_SHA256 | PHAR_SIG_OPENSSL_SHA512 => {
            Err("unable to process private key".into())
        }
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
) -> Result<Vec<u8>, String> {
    let body = &all[..end_of_phar.min(all.len())];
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
        PHAR_SIG_OPENSSL | PHAR_SIG_OPENSSL_SHA256 | PHAR_SIG_OPENSSL_SHA512 => {
            return Err("openssl signature could not be verified".into());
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
    if all.len() < PHAR_HALT_MARKER.len() {
        return Err(map_corrupt(fname, "truncated entry"));
    }
    // the whole-file compression wrappers are peeled first
    if all.starts_with(&[0x1f, 0x8b, 0x08]) || all.starts_with(b"BZh") {
        let gzip = all[0] == 0x1f;
        if (gzip && !capabilities.zlib) || (!gzip && !capabilities.bz2) {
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
        let raw = if gzip {
            compression::decompress(compression::Codec::Gzip, all).ok_or_else(|| {
                format!(
                    "unable to decompress gzipped phar archive \"{}\"",
                    String::from_utf8_lossy(fname)
                )
            })?
        } else {
            compression::decompress(compression::Codec::Bzip2, all).ok_or_else(|| {
                format!(
                    "unable to decompress bzipped phar archive \"{}\"",
                    String::from_utf8_lossy(fname)
                )
            })?
        };
        // the wrapper hides the container: detect it again on the raw bytes
        let mut a = if raw.len() < PHAR_HALT_MARKER.len() {
            return Err(map_corrupt(fname, "truncated entry"));
        } else if raw.starts_with(b"PK\x03\x04") {
            zipfmt::parse_zipfile(&raw, fname, alias, capabilities)?
        } else if raw.len() >= 512 && tar::is_tar(&raw, fname) {
            tar::parse_tarfile(&raw, fname, alias)?
        } else {
            parse_uncompressed(&raw, fname, alias, capabilities)?
        };
        a.compression = if all[0] == 0x1f {
            PHAR_FILE_COMPRESSED_GZ
        } else {
            PHAR_FILE_COMPRESSED_BZ2
        };
        // `myphar->flags = compression` (tar.c:293), OR'd into the manifest
        // flags for the phar format (phar.c:845)
        a.flags |= a.compression;
        return Ok(a);
    }
    if all.starts_with(b"PK\x03\x04") {
        return zipfmt::parse_zipfile(all, fname, alias, capabilities);
    }
    if all.len() >= 512 && tar::is_tar(all, fname) {
        return tar::parse_tarfile(all, fname, alias);
    }
    parse_uncompressed(all, fname, alias, capabilities)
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
        arch.alias_explicit = true;
        p += tmp_len;
    } else if let Some(a) = alias.filter(|a| !a.is_empty()) {
        arch.alias = a.to_vec();
        arch.is_temporary_alias = true;
        arch.alias_explicit = true;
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
fn state_require_hash() -> bool {
    CURRENT_REQUIRE_HASH.with(|c| c.get())
}

thread_local! {
    /// the `phar.require_hash` value the parsers consult (the VM refreshes it
    /// on every entry point)
    static CURRENT_REQUIRE_HASH: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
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
    let digest = verify_signature(sig_flags, all, end_of_phar, sig).map_err(|e| {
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
/// hash over `archive + entry name`.
pub fn inode_of(fname: &[u8], name: &[u8]) -> u16 {
    let mut tmp = Vec::with_capacity(fname.len() + name.len());
    tmp.extend_from_slice(fname);
    tmp.extend_from_slice(name);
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

    arch.virtual_dirs.clear();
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
    let mut manifest = Vec::with_capacity(manifest_len);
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
        put32(&mut manifest, e.timestamp);
        put32(&mut manifest, e.compressed_filesize);
        put32(&mut manifest, e.crc32);
        put32(&mut manifest, e.flags);
        let md = e.metadata.as_ref().map(|m| m.as_bytes().to_vec());
        put32(&mut manifest, md.as_ref().map_or(0, |m| m.len()) as u32);
        if let Some(m) = &md {
            manifest.extend_from_slice(m);
        }
        // `phar_flush_ex` reads unchanged entries through the old offsets
        // before re-pointing them, and the rebuilt image stays live as the
        // archive's stream, so the contents are kept here too: a buffered
        // (`donotflush`) flush discards the image it just built
        let pending = if e.is_dir {
            None
        } else {
            let data = match &e.content {
                Some(c) => c.clone(),
                None => entry_content(all, e, &arch.fname)?,
            };
            e.content = Some(data.clone());
            Some(data)
        };
        e.offset = data_offset;
        e.header_offset = 0;
        e.is_modified = false;
        if let Some(data) = pending {
            let stored = compress_for(e.flags, &data)?;
            e.compressed_filesize = stored.len() as u32;
            data_offset += stored.len() as u64;
            body.extend_from_slice(&stored);
        }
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
    // creating: the directory has to exist
    match name.iter().rposition(|&c| c == b'/') {
        Some(i) => std::fs::metadata(std::ffi::OsStr::new(&bytes_to_str(&name[..i]))).is_ok(),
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
                if pos.is_none() {
                    return fail;
                }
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
    file.read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// The bytes entry offsets refer to. A whole-archive compressed file is
/// decompressed once on open in Zend, so its offsets index this image.
pub fn archive_image(fname: &[u8], compression: u32) -> Result<Vec<u8>, String> {
    let raw = read_file(fname).unwrap_or_default();
    let (codec, format) = match compression {
        PHAR_FILE_COMPRESSED_GZ => (compression::Codec::Gzip, "gzipped"),
        PHAR_FILE_COMPRESSED_BZ2 => (compression::Codec::Bzip2, "bzipped"),
        _ => return Ok(raw),
    };
    compression::decompress(codec, &raw).ok_or_else(|| {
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

/// `phar_ini_modify_handler` for `phar.readonly`: the setting cannot be turned
/// off at runtime when it was on at startup, and every open non-data archive's
/// write bit follows it (`phar_set_writeable_bit`).
pub fn ini_handler(vm: &mut Vm, readonly: bool, startup: bool) -> bool {
    if startup {
        vm.ext.phar.readonly_orig = readonly;
        return true;
    }
    if vm.ext.phar.readonly_orig && !readonly {
        return false;
    }
    for a in &vm.ext.phar.archives {
        if !a.borrow().is_data {
            a.borrow_mut().is_writeable = !readonly;
        }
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

/// `phar_open_from_filename`: reuse a cached archive, otherwise parse the file.
pub fn open_from_filename(
    vm: &mut Vm,
    fname: &[u8],
    alias: Option<&[u8]>,
) -> Result<Rc<RefCell<Archive>>, String> {
    set_require_hash(vm.ini_on(b"phar.require_hash"));
    if let Some(a) = vm.ext.phar.get(fname) {
        return Ok(a);
    }
    let Some((all, version, file)) = read_versioned_image(fname) else {
        return Err(format!(
            "unable to open phar for reading \"{}\"",
            String::from_utf8_lossy(fname)
        ));
    };
    let mut a = parse(&all, fname, alias, Capabilities::of(vm))?;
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
    let info = detect_ext(&vm.ext.phar, fname, is_executable, 0, true);
    let info = if info.ok {
        info
    } else {
        let create = detect_ext(&vm.ext.phar, fname, is_executable, 1, true);
        if !create.ok {
            return Err(if create.ext_len == -2 {
                format!(
                    "Cannot create a phar archive from a URL like \"{}\". Phar objects can only be created from local files",
                    String::from_utf8_lossy(fname)
                )
            } else {
                format!(
                    "Cannot create phar '{}', file extension (or combination) not recognised or the directory does not exist",
                    String::from_utf8_lossy(fname)
                )
            });
        }
        create
    };
    let _ = info;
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
        return match parse(&all, fname, alias, Capabilities::of(vm)) {
            Ok(mut a) => {
                // `phar_open_from_fp` cannot take an alias another live archive
                // already answers to (phar.c:1292)
                if let Some(ex) = vm.ext.phar.lookup_alias(&a.alias)
                    && ex.borrow().fname != fname
                    && Rc::strong_count(&ex) > 1
                {
                    let f = String::from_utf8_lossy(fname);
                    return Err(match (a.is_tar, a.is_zip) {
                        (true, _) => format!(
                            "phar error: Unable to add tar-based phar \"{f}\", alias is already in use"
                        ),
                        (_, true) => format!(
                            "phar error: Unable to add zip-based phar \"{f}\" with {} alias, alias is already in use",
                            if alias.is_some() {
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
    let full =
        crate::builtins::fs::expand_filepath(vm, fname, None).unwrap_or_else(|| fname.to_vec());
    let mut a = Archive::new(full.clone());
    a.is_writeable = true;
    a.is_brandnew = true;
    a.ext_len = ext_len_of(&full);
    // the extension picks the container, as phar_open_or_create_filename does
    let ext = &fname[info.ext_start..info.ext_start + info.ext_len.max(0) as usize];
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
        a.alias_explicit = alias.is_some();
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
    let (fname, compression) = {
        let arch = a.borrow();
        (arch.fname.clone(), arch.compression)
    };
    let existing = archive_image(&fname, compression)?;
    let out = {
        let mut arch = a.borrow_mut();
        if arch.is_zip {
            zipfmt::flush_zip(&mut arch, &existing)?
        } else if arch.is_tar {
            tar::flush_tar(&mut arch, &existing)?
        } else {
            flush_phar(&mut arch, &existing)?
        }
    };
    if a.borrow().donotflush {
        return Ok(());
    }
    let out = encode_archive_image(out, compression)?;
    // `phar->is_modified` is never cleared by `phar_flush`, so `getModified()`
    // keeps reporting true for the rest of the request
    write_file(&fname, &out)
        .map_err(|e| format!("unable to open new phar \"{}\" for writing", e))?;
    let _ = vm;
    Ok(())
}
