//! Native runtime binary symbol index (`.phprs-idx` v2).
//!
//! Replaces PHP-land Composer `ClassLoader` callbacks and eager `autoload.files`
//! with a read-only `mmap`'d binary table mapping classes, interfaces, traits,
//! enums, functions, and constants directly to canonicalized file entries,
//! lock-free per-file compiled templates (`OnceLock<Arc<CompiledEntry>>`), and
//! optional AOT-precompiled bytecode blobs for zero-source-I/O cold startup.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use xxhash_rust::xxh3::{Xxh3, xxh3_64};

use crate::compiled_cache::CompiledEntry;
pub use crate::compiled_cache::PrecompileContext;

pub const INDEX_MAGIC: [u8; 8] = *b"PHPRSIDX";
pub const INDEX_VERSION: u32 = 2;

/// Authoritative index: symbols absent from the index do not exist unless a
/// userland `spl_autoload_register` callback supplies them.
pub const FLAG_AUTHORITATIVE: u32 = 1 << 0;
/// Check `mtime_ns` before reusing a cached or precompiled template.
pub const FLAG_VERIFY_MTIME: u32 = 1 << 1;
/// Index carries AOT-precompiled bytecode templates in its `TemplatesSection`.
pub const FLAG_PRECOMPILED: u32 = 1 << 2;

/// File entry flag: file contains top-level side effects.
pub const FILE_FLAG_SIDE_EFFECTS: u16 = 1 << 0;
/// File entry flag: file contains conditional declarations (e.g. `if (!function_exists(...))`).
pub const FILE_FLAG_CONDITIONAL: u16 = 1 << 1;

const HEADER_SIZE: usize = 112;
const CHECKSUM_OFFSET: usize = 104;
const FILE_ENTRY_SIZE: usize = 32;
const SYMBOL_SLOT_SIZE: usize = 16;

/// Compile-time ABI fingerprint for embedded precompiled bytecode.
pub fn current_abi_hash() -> u64 {
    static HASH: OnceLock<u64> = OnceLock::new();
    *HASH.get_or_init(|| {
        env!("PHPRS_INDEX_ABI_HASH")
            .parse::<u64>()
            .expect("valid build-time PHPRS_INDEX_ABI_HASH")
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum SymbolKind {
    Class = 0,
    Interface = 1,
    Trait = 2,
    Enum = 3,
    Function = 4,
    Constant = 5,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IndexStats {
    pub version: u32,
    pub flags: u32,
    pub file_count: u32,
    pub class_count: u32,
    pub func_count: u32,
    pub const_count: u32,
    pub eager_count: u32,
    pub precompiled_count: u32,
    pub templates_bytes: u32,
    pub abi_hash: u64,
    pub abi_matches: bool,
    pub byte_len: usize,
}

#[derive(Debug)]
pub enum IndexError {
    Io(std::io::Error),
    Format(&'static str),
}

impl fmt::Display for IndexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "symbol index I/O error: {e}"),
            Self::Format(msg) => write!(f, "invalid symbol index: {msg}"),
        }
    }
}

impl std::error::Error for IndexError {}

impl From<std::io::Error> for IndexError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

/// Content hash helper (xxh3-64) exposed so CLI index builders share the same
/// hash implementation without adding an extra dependency.
pub fn content_hash(bytes: &[u8]) -> u64 {
    xxh3_64(bytes)
}

/// Canonicalize a PHP constant name: strip optional leading `\`, lowercase the
/// namespace prefix (ASCII), and preserve the constant short name's case.
pub fn canonicalize_const_key<'a>(name: &'a [u8], buffer: &'a mut [u8; 128]) -> Cow<'a, [u8]> {
    let name = name.strip_prefix(b"\\").unwrap_or(name);
    let Some(pos) = name.iter().rposition(|&b| b == b'\\') else {
        return Cow::Borrowed(name);
    };
    if !name[..pos].iter().any(u8::is_ascii_uppercase) {
        return Cow::Borrowed(name);
    }
    if let Some(buf) = buffer.get_mut(..name.len()) {
        buf.copy_from_slice(name);
        buf[..pos].make_ascii_lowercase();
        Cow::Borrowed(buf)
    } else {
        let mut owned = name.to_vec();
        owned[..pos].make_ascii_lowercase();
        Cow::Owned(owned)
    }
}

fn canonicalize_ci_name(name: &[u8]) -> Vec<u8> {
    let name = name.strip_prefix(b"\\").unwrap_or(name);
    name.to_ascii_lowercase()
}

#[inline]
fn read_u16_le(bytes: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([bytes[off], bytes[off + 1]])
}

#[inline]
fn read_u32_le(bytes: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
}

#[inline]
fn read_u64_le(bytes: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        bytes[off],
        bytes[off + 1],
        bytes[off + 2],
        bytes[off + 3],
        bytes[off + 4],
        bytes[off + 5],
        bytes[off + 6],
        bytes[off + 7],
    ])
}

fn compute_checksum(bytes: &[u8]) -> u64 {
    let mut h = Xxh3::new();
    h.update(&bytes[..CHECKSUM_OFFSET]);
    h.update(&bytes[HEADER_SIZE..]);
    h.digest()
}

#[derive(Clone, Copy, Debug)]
struct ParsedHeader {
    version: u32,
    flags: u32,
    root_off: u32,
    root_len: u32,
    file_count: u32,
    files_off: u32,
    class_count: u32,
    class_cap: u32,
    class_off: u32,
    func_count: u32,
    func_cap: u32,
    func_off: u32,
    const_count: u32,
    const_cap: u32,
    const_off: u32,
    eager_count: u32,
    eager_off: u32,
    strpool_off: u32,
    strpool_len: u32,
    precompiled_count: u32,
    abi_hash: u64,
    templates_off: u32,
    templates_len: u32,
    checksum: u64,
}

fn check_range(total: usize, off: u32, count: u32, elem_size: usize) -> Result<(), IndexError> {
    let off = off as usize;
    let byte_len = (count as usize)
        .checked_mul(elem_size)
        .ok_or(IndexError::Format("section size overflow"))?;
    let end = off
        .checked_add(byte_len)
        .ok_or(IndexError::Format("section offset overflow"))?;
    if end > total {
        return Err(IndexError::Format("section extends past EOF"));
    }
    Ok(())
}

impl ParsedHeader {
    fn parse(bytes: &[u8]) -> Result<Self, IndexError> {
        if bytes.len() < HEADER_SIZE {
            return Err(IndexError::Format("file smaller than header"));
        }
        if bytes[0..8] != INDEX_MAGIC {
            return Err(IndexError::Format("bad magic bytes"));
        }
        let version = read_u32_le(bytes, 8);
        if version != INDEX_VERSION {
            return Err(IndexError::Format("unsupported index version"));
        }
        let header = Self {
            version,
            flags: read_u32_le(bytes, 12),
            root_off: read_u32_le(bytes, 16),
            root_len: read_u32_le(bytes, 20),
            file_count: read_u32_le(bytes, 24),
            files_off: read_u32_le(bytes, 28),
            class_count: read_u32_le(bytes, 32),
            class_cap: read_u32_le(bytes, 36),
            class_off: read_u32_le(bytes, 40),
            func_count: read_u32_le(bytes, 44),
            func_cap: read_u32_le(bytes, 48),
            func_off: read_u32_le(bytes, 52),
            const_count: read_u32_le(bytes, 56),
            const_cap: read_u32_le(bytes, 60),
            const_off: read_u32_le(bytes, 64),
            eager_count: read_u32_le(bytes, 68),
            eager_off: read_u32_le(bytes, 72),
            strpool_off: read_u32_le(bytes, 76),
            strpool_len: read_u32_le(bytes, 80),
            precompiled_count: read_u32_le(bytes, 84),
            abi_hash: read_u64_le(bytes, 88),
            templates_off: read_u32_le(bytes, 96),
            templates_len: read_u32_le(bytes, 100),
            checksum: read_u64_le(bytes, CHECKSUM_OFFSET),
        };
        if header.checksum != compute_checksum(bytes) {
            return Err(IndexError::Format("checksum mismatch"));
        }
        let total = bytes.len();
        check_range(total, header.files_off, header.file_count, FILE_ENTRY_SIZE)?;
        check_range(total, header.class_off, header.class_cap, SYMBOL_SLOT_SIZE)?;
        check_range(total, header.func_off, header.func_cap, SYMBOL_SLOT_SIZE)?;
        check_range(total, header.const_off, header.const_cap, SYMBOL_SLOT_SIZE)?;
        check_range(total, header.eager_off, header.eager_count, 4)?;
        check_range(total, header.strpool_off, header.strpool_len, 1)?;
        check_range(total, header.templates_off, header.templates_len, 1)?;
        for cap in [header.class_cap, header.func_cap, header.const_cap] {
            if cap != 0 && !cap.is_power_of_two() {
                return Err(IndexError::Format(
                    "hash table capacity is not a power of two",
                ));
            }
        }
        if header.root_off.saturating_add(header.root_len) > header.strpool_len {
            return Err(IndexError::Format("root path out of string pool bounds"));
        }
        Ok(header)
    }
}

pub(crate) enum Backing {
    #[cfg(unix)]
    Mmap {
        ptr: *const u8,
        len: usize,
    },
    Owned(Vec<u8>),
}

// SAFETY: `Backing::Mmap` points to an immutable `PROT_READ | MAP_PRIVATE`
// mapping whose lifetime is tied exclusively to `Backing`'s `Drop`.
unsafe impl Send for Backing {}
unsafe impl Sync for Backing {}

impl Backing {
    pub(crate) fn mmap_file(path: &Path) -> Result<Arc<Self>, IndexError> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let file = std::fs::File::open(path)?;
            let len = usize::try_from(file.metadata()?.len())
                .map_err(|_| IndexError::Format("file exceeds addressable memory"))?;
            if len == 0 {
                return Ok(Arc::new(Self::Owned(Vec::new())));
            }
            let ptr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    len,
                    libc::PROT_READ,
                    libc::MAP_PRIVATE,
                    file.as_raw_fd(),
                    0,
                )
            };
            if ptr == libc::MAP_FAILED {
                return Err(IndexError::Io(std::io::Error::last_os_error()));
            }
            Ok(Arc::new(Self::Mmap {
                ptr: ptr as *const u8,
                len,
            }))
        }
        #[cfg(not(unix))]
        {
            Ok(Arc::new(Self::Owned(std::fs::read(path)?)))
        }
    }

    #[inline]
    pub(crate) fn as_slice(&self) -> &[u8] {
        match self {
            #[cfg(unix)]
            Self::Mmap { ptr, len } => unsafe { std::slice::from_raw_parts(*ptr, *len) },
            Self::Owned(v) => v.as_slice(),
        }
    }
}

impl Drop for Backing {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Self::Mmap { ptr, len } = *self {
            if len > 0 {
                unsafe {
                    libc::munmap(ptr as *mut libc::c_void, len);
                }
            }
        }
    }
}

struct IndexStorage {
    backing: Arc<Backing>,
    start: usize,
    len: usize,
}

impl IndexStorage {
    #[inline]
    fn as_slice(&self) -> &[u8] {
        &self.backing.as_slice()[self.start..self.start + self.len]
    }
}

/// Process-wide, thread-safe, zero-copy symbol index and lock-free template cache.
pub struct SymbolIndex {
    storage: IndexStorage,
    header: ParsedHeader,
    root: Vec<u8>,
    abi_matches: bool,
    templates: Box<[OnceLock<Arc<CompiledEntry>>]>,
    canon_paths: Box<[OnceLock<Box<[u8]>>]>,
}

impl SymbolIndex {
    /// Open and `mmap` (read-only) a `.phprs-idx` file from disk.
    pub fn open(path: &Path) -> Result<Arc<Self>, IndexError> {
        let backing = Backing::mmap_file(path)?;
        let len = backing.as_slice().len();
        if len < HEADER_SIZE {
            return Err(IndexError::Format("file smaller than header"));
        }
        Self::from_storage(IndexStorage {
            backing,
            start: 0,
            len,
        })
    }

    /// Zero-copy slice constructor used by `PrxBundle` to mount an embedded
    /// `.phprs-idx` v2 section straight from the bundle's shared `mmap`.
    pub(crate) fn from_backing_slice(
        backing: Arc<Backing>,
        start: usize,
        len: usize,
    ) -> Result<Arc<Self>, IndexError> {
        let total = backing.as_slice().len();
        if start.checked_add(len).is_none_or(|end| end > total) {
            return Err(IndexError::Format("index slice out of backing bounds"));
        }
        Self::from_storage(IndexStorage {
            backing,
            start,
            len,
        })
    }

    /// Load a `.phprs-idx` image from an in-memory buffer.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Arc<Self>, IndexError> {
        let len = bytes.len();
        Self::from_storage(IndexStorage {
            backing: Arc::new(Backing::Owned(bytes)),
            start: 0,
            len,
        })
    }

    fn from_storage(storage: IndexStorage) -> Result<Arc<Self>, IndexError> {
        let bytes = storage.as_slice();
        let header = ParsedHeader::parse(bytes)?;
        let strpool = &bytes[header.strpool_off as usize
            ..(header.strpool_off as usize + header.strpool_len as usize)];
        let root = strpool
            [header.root_off as usize..(header.root_off as usize + header.root_len as usize)]
            .to_vec();
        let file_count = header.file_count as usize;
        let tmpl_total = header.templates_len as usize;
        // Validate every file entry's string pool and template bounds once up front.
        for fid in 0..file_count {
            let off = header.files_off as usize + fid * FILE_ENTRY_SIZE;
            let path_off = read_u32_le(bytes, off) as usize;
            let path_len = read_u16_le(bytes, off + 4) as usize;
            if path_off.saturating_add(path_len) > strpool.len() {
                return Err(IndexError::Format("file path out of string pool bounds"));
            }
            let tmpl_off = read_u32_le(bytes, off + 24) as usize;
            let tmpl_len = read_u32_le(bytes, off + 28) as usize;
            if tmpl_len > 0 && tmpl_off.saturating_add(tmpl_len) > tmpl_total {
                return Err(IndexError::Format("template slice out of bounds"));
            }
        }
        // Validate eager file IDs once up front.
        for i in 0..header.eager_count as usize {
            let fid = read_u32_le(bytes, header.eager_off as usize + i * 4) as usize;
            if fid >= file_count {
                return Err(IndexError::Format("eager file id out of range"));
            }
        }
        let abi_matches = header.abi_hash != 0 && header.abi_hash == current_abi_hash();
        let mut templates = Vec::with_capacity(file_count);
        templates.resize_with(file_count, OnceLock::new);
        let mut canon_paths = Vec::with_capacity(file_count);
        canon_paths.resize_with(file_count, OnceLock::new);
        Ok(Arc::new(Self {
            storage,
            header,
            root,
            abi_matches,
            templates: templates.into_boxed_slice(),
            canon_paths: canon_paths.into_boxed_slice(),
        }))
    }

    #[inline]
    fn bytes(&self) -> &[u8] {
        self.storage.as_slice()
    }

    #[inline]
    fn strpool(&self) -> &[u8] {
        let b = self.bytes();
        let start = self.header.strpool_off as usize;
        &b[start..start + self.header.strpool_len as usize]
    }

    #[inline]
    fn templates_blob(&self) -> &[u8] {
        let b = self.bytes();
        let start = self.header.templates_off as usize;
        &b[start..start + self.header.templates_len as usize]
    }

    pub fn root(&self) -> PathBuf {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            PathBuf::from(std::ffi::OsStr::from_bytes(&self.root))
        }
        #[cfg(not(unix))]
        {
            PathBuf::from(String::from_utf8_lossy(&self.root).into_owned())
        }
    }

    pub fn stats(&self) -> IndexStats {
        IndexStats {
            version: self.header.version,
            flags: self.header.flags,
            file_count: self.header.file_count,
            class_count: self.header.class_count,
            func_count: self.header.func_count,
            const_count: self.header.const_count,
            eager_count: self.header.eager_count,
            precompiled_count: self.header.precompiled_count,
            templates_bytes: self.header.templates_len,
            abi_hash: self.header.abi_hash,
            abi_matches: self.abi_matches,
            byte_len: self.bytes().len(),
        }
    }

    #[inline]
    pub fn file_count(&self) -> usize {
        self.header.file_count as usize
    }

    #[inline]
    pub fn is_authoritative(&self) -> bool {
        self.header.flags & FLAG_AUTHORITATIVE != 0
    }

    #[inline]
    pub fn verify_mtime(&self) -> bool {
        self.header.flags & FLAG_VERIFY_MTIME != 0
    }

    #[inline]
    pub fn has_precompiled(&self) -> bool {
        self.header.flags & FLAG_PRECOMPILED != 0 && self.abi_matches
    }

    /// Look up an already-lowercased, leading-`\`-stripped class/interface/trait/enum name.
    #[inline]
    pub fn lookup_class(&self, lc_name: &[u8]) -> Option<u32> {
        self.lookup_table(self.header.class_off, self.header.class_cap, lc_name)
    }

    /// Look up an already-lowercased, leading-`\`-stripped function name.
    #[inline]
    pub fn lookup_function(&self, lc_name: &[u8]) -> Option<u32> {
        self.lookup_table(self.header.func_off, self.header.func_cap, lc_name)
    }

    /// Look up a canonicalized constant name (namespace lowercased, short name exact).
    #[inline]
    pub fn lookup_constant(&self, canonical_name: &[u8]) -> Option<u32> {
        self.lookup_table(self.header.const_off, self.header.const_cap, canonical_name)
    }

    fn lookup_table(&self, table_off: u32, cap: u32, key: &[u8]) -> Option<u32> {
        if cap == 0 || key.len() > u16::MAX as usize {
            return None;
        }
        let bytes = self.bytes();
        let strpool = self.strpool();
        let h = xxh3_64(key);
        let mask = (cap - 1) as usize;
        let tag = ((h >> 32) as u32) | 1;
        let key_len = key.len() as u16;
        let base = table_off as usize;
        let mut idx = (h as usize) & mask;
        for _ in 0..cap {
            let slot_off = base + idx * SYMBOL_SLOT_SIZE;
            let slot_tag = read_u32_le(bytes, slot_off);
            if slot_tag == 0 {
                return None;
            }
            if slot_tag == tag && read_u16_le(bytes, slot_off + 8) == key_len {
                let name_off = read_u32_le(bytes, slot_off + 4) as usize;
                let end = name_off + key.len();
                if end <= strpool.len() && &strpool[name_off..end] == key {
                    let fid = read_u32_le(bytes, slot_off + 12);
                    return (fid < self.header.file_count).then_some(fid);
                }
            }
            idx = (idx + 1) & mask;
        }
        None
    }

    /// File IDs that must run eagerly at request start (pure side-effect files).
    pub fn eager_files(&self) -> Vec<u32> {
        let bytes = self.bytes();
        let base = self.header.eager_off as usize;
        (0..self.header.eager_count as usize)
            .map(|i| read_u32_le(bytes, base + i * 4))
            .collect()
    }

    /// Return the relative path bytes stored for `file_id`.
    pub fn file_rel_path(&self, file_id: u32) -> &[u8] {
        let bytes = self.bytes();
        let off = self.header.files_off as usize + (file_id as usize) * FILE_ENTRY_SIZE;
        let path_off = read_u32_le(bytes, off) as usize;
        let path_len = read_u16_le(bytes, off + 4) as usize;
        &self.strpool()[path_off..path_off + path_len]
    }

    /// Return the canonicalized absolute path bytes for `file_id` (computed lazily once).
    pub fn file_abs_path(&self, file_id: u32) -> &[u8] {
        self.canon_paths[file_id as usize].get_or_init(|| {
            let rel = self.file_rel_path(file_id);
            if rel.starts_with(b"/") || self.root.is_empty() {
                return rel.to_vec().into_boxed_slice();
            }
            let mut full = Vec::with_capacity(self.root.len() + 1 + rel.len());
            full.extend_from_slice(&self.root);
            if !self.root.ends_with(b"/") {
                full.push(b'/');
            }
            full.extend_from_slice(rel);
            full.into_boxed_slice()
        })
    }

    #[inline]
    pub fn file_mtime_ns(&self, file_id: u32) -> u64 {
        let off = self.header.files_off as usize + (file_id as usize) * FILE_ENTRY_SIZE;
        read_u64_le(self.bytes(), off + 8)
    }

    #[inline]
    pub fn file_content_hash(&self, file_id: u32) -> u64 {
        let off = self.header.files_off as usize + (file_id as usize) * FILE_ENTRY_SIZE;
        read_u64_le(self.bytes(), off + 16)
    }

    #[inline]
    fn file_template_slice(&self, file_id: u32) -> Option<&[u8]> {
        if !self.abi_matches {
            return None;
        }
        let off = self.header.files_off as usize + (file_id as usize) * FILE_ENTRY_SIZE;
        let tmpl_off = read_u32_le(self.bytes(), off + 24) as usize;
        let tmpl_len = read_u32_le(self.bytes(), off + 28) as usize;
        if tmpl_len == 0 {
            return None;
        }
        Some(&self.templates_blob()[tmpl_off..tmpl_off + tmpl_len])
    }

    /// Return the cached compiled template for `file_id`, lazily decoding an
    /// AOT-precompiled blob from the `mmap`'d `.phprs-idx` image on first use.
    pub(crate) fn load_or_decode_template(&self, file_id: u32) -> Option<&Arc<CompiledEntry>> {
        let slot = self.templates.get(file_id as usize)?;
        if let Some(entry) = slot.get() {
            return Some(entry);
        }
        let blob = self.file_template_slice(file_id)?;
        let _untracked = crate::mem::pause();
        let decoded = CompiledEntry::decode_bytes(blob)?;
        let _ = slot.set(decoded);
        slot.get()
    }

    #[inline]
    pub(crate) fn cache_template(&self, file_id: u32, entry: Arc<CompiledEntry>) {
        if let Some(slot) = self.templates.get(file_id as usize) {
            let _ = slot.set(entry);
        }
    }
}

struct PendingFile {
    rel_path: Vec<u8>,
    flags: u16,
    mtime_ns: u64,
    content_hash: u64,
    precompiled: Option<Vec<u8>>,
}

struct PendingSymbol {
    key: Vec<u8>,
    kind: SymbolKind,
    file_id: u32,
}

/// Builder for `.phprs-idx` v2 binary symbol index images.
#[derive(Default)]
pub struct SymbolIndexBuilder {
    files: Vec<PendingFile>,
    classes: HashMap<Vec<u8>, PendingSymbol>,
    functions: HashMap<Vec<u8>, PendingSymbol>,
    constants: HashMap<Vec<u8>, PendingSymbol>,
    eager_files: Vec<u32>,
}

impl SymbolIndexBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_file(
        &mut self,
        rel_path: Vec<u8>,
        mtime_ns: u64,
        content_hash: u64,
        flags: u16,
    ) -> u32 {
        self.add_file_with_template(rel_path, mtime_ns, content_hash, flags, None)
    }

    pub fn add_file_with_template(
        &mut self,
        rel_path: Vec<u8>,
        mtime_ns: u64,
        content_hash: u64,
        flags: u16,
        precompiled: Option<Vec<u8>>,
    ) -> u32 {
        let id = self.files.len() as u32;
        self.files.push(PendingFile {
            rel_path,
            flags,
            mtime_ns,
            content_hash,
            precompiled,
        });
        id
    }

    /// Register a class/interface/trait/enum symbol. Returns `false` if already registered.
    pub fn add_class(&mut self, fqn: &[u8], kind: SymbolKind, file_id: u32) -> bool {
        let key = canonicalize_ci_name(fqn);
        if key.is_empty() || key.len() > u16::MAX as usize || self.classes.contains_key(&key) {
            return false;
        }
        self.classes
            .insert(key.clone(), PendingSymbol { key, kind, file_id });
        true
    }

    /// Register a top-level function symbol. Returns `false` if already registered.
    pub fn add_function(&mut self, fqn: &[u8], file_id: u32) -> bool {
        let key = canonicalize_ci_name(fqn);
        if key.is_empty() || key.len() > u16::MAX as usize || self.functions.contains_key(&key) {
            return false;
        }
        self.functions.insert(
            key.clone(),
            PendingSymbol {
                key,
                kind: SymbolKind::Function,
                file_id,
            },
        );
        true
    }

    /// Register a top-level constant symbol. Returns `false` if already registered.
    pub fn add_constant(&mut self, fqn: &[u8], file_id: u32) -> bool {
        let mut buf = [0u8; 128];
        let key = canonicalize_const_key(fqn, &mut buf).into_owned();
        if key.is_empty() || key.len() > u16::MAX as usize || self.constants.contains_key(&key) {
            return false;
        }
        self.constants.insert(
            key.clone(),
            PendingSymbol {
                key,
                kind: SymbolKind::Constant,
                file_id,
            },
        );
        true
    }

    pub fn add_eager_file(&mut self, file_id: u32) {
        if !self.eager_files.contains(&file_id) {
            self.eager_files.push(file_id);
        }
    }

    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    pub fn class_count(&self) -> usize {
        self.classes.len()
    }

    pub fn function_count(&self) -> usize {
        self.functions.len()
    }

    pub fn constant_count(&self) -> usize {
        self.constants.len()
    }

    pub fn eager_count(&self) -> usize {
        self.eager_files.len()
    }

    pub fn precompiled_count(&self) -> usize {
        self.files
            .iter()
            .filter(|f| f.precompiled.is_some())
            .count()
    }

    /// Serialize the index into a deterministic, 8-byte aligned `.phprs-idx` v2 byte buffer.
    pub fn build(&self, root: &[u8], flags: u32) -> Vec<u8> {
        let mut strpool = Vec::new();
        let mut pool_intern = |s: &[u8]| -> (u32, u32) {
            let off = strpool.len() as u32;
            strpool.extend_from_slice(s);
            (off, s.len() as u32)
        };

        let (root_off, root_len) = pool_intern(root);

        let mut templates_blob = Vec::new();
        let mut precompiled_count = 0u32;
        let file_entries: Vec<(u32, u16, u16, u64, u64, u32, u32)> = self
            .files
            .iter()
            .map(|f| {
                let (off, len) = pool_intern(&f.rel_path);
                let (tmpl_off, tmpl_len) = match &f.precompiled {
                    Some(blob) if !blob.is_empty() => {
                        let toff = templates_blob.len() as u32;
                        templates_blob.extend_from_slice(blob);
                        precompiled_count += 1;
                        (toff, blob.len() as u32)
                    }
                    _ => (0, 0),
                };
                (
                    off,
                    len as u16,
                    f.flags,
                    f.mtime_ns,
                    f.content_hash,
                    tmpl_off,
                    tmpl_len,
                )
            })
            .collect();

        let class_table = build_hash_table(&self.classes, &mut pool_intern);
        let func_table = build_hash_table(&self.functions, &mut pool_intern);
        let const_table = build_hash_table(&self.constants, &mut pool_intern);

        let files_off = HEADER_SIZE;
        let class_off = align8(files_off + file_entries.len() * FILE_ENTRY_SIZE);
        let func_off = align8(class_off + class_table.len() * SYMBOL_SLOT_SIZE);
        let const_off = align8(func_off + func_table.len() * SYMBOL_SLOT_SIZE);
        let eager_off = align8(const_off + const_table.len() * SYMBOL_SLOT_SIZE);
        let strpool_off = align8(eager_off + self.eager_files.len() * 4);
        let templates_off = align8(strpool_off + strpool.len());
        let total_len = templates_off + templates_blob.len();

        let (flags, abi_hash) = if precompiled_count > 0 {
            (flags | FLAG_PRECOMPILED, current_abi_hash())
        } else {
            (flags & !FLAG_PRECOMPILED, 0)
        };

        let mut out = vec![0u8; total_len];
        out[0..8].copy_from_slice(&INDEX_MAGIC);
        write_u32_le(&mut out, 8, INDEX_VERSION);
        write_u32_le(&mut out, 12, flags);
        write_u32_le(&mut out, 16, root_off);
        write_u32_le(&mut out, 20, root_len);
        write_u32_le(&mut out, 24, file_entries.len() as u32);
        write_u32_le(&mut out, 28, files_off as u32);
        write_u32_le(&mut out, 32, self.classes.len() as u32);
        write_u32_le(&mut out, 36, class_table.len() as u32);
        write_u32_le(&mut out, 40, class_off as u32);
        write_u32_le(&mut out, 44, self.functions.len() as u32);
        write_u32_le(&mut out, 48, func_table.len() as u32);
        write_u32_le(&mut out, 52, func_off as u32);
        write_u32_le(&mut out, 56, self.constants.len() as u32);
        write_u32_le(&mut out, 60, const_table.len() as u32);
        write_u32_le(&mut out, 64, const_off as u32);
        write_u32_le(&mut out, 68, self.eager_files.len() as u32);
        write_u32_le(&mut out, 72, eager_off as u32);
        write_u32_le(&mut out, 76, strpool_off as u32);
        write_u32_le(&mut out, 80, strpool.len() as u32);
        write_u32_le(&mut out, 84, precompiled_count);
        write_u64_le(&mut out, 88, abi_hash);
        write_u32_le(&mut out, 96, templates_off as u32);
        write_u32_le(&mut out, 100, templates_blob.len() as u32);

        for (i, &(path_off, path_len, fflags, mtime_ns, chash, tmpl_off, tmpl_len)) in
            file_entries.iter().enumerate()
        {
            let off = files_off + i * FILE_ENTRY_SIZE;
            write_u32_le(&mut out, off, path_off);
            write_u16_le(&mut out, off + 4, path_len);
            write_u16_le(&mut out, off + 6, fflags);
            write_u64_le(&mut out, off + 8, mtime_ns);
            write_u64_le(&mut out, off + 16, chash);
            write_u32_le(&mut out, off + 24, tmpl_off);
            write_u32_le(&mut out, off + 28, tmpl_len);
        }

        write_symbol_table(&mut out, class_off, &class_table);
        write_symbol_table(&mut out, func_off, &func_table);
        write_symbol_table(&mut out, const_off, &const_table);

        for (i, &fid) in self.eager_files.iter().enumerate() {
            write_u32_le(&mut out, eager_off + i * 4, fid);
        }

        out[strpool_off..strpool_off + strpool.len()].copy_from_slice(&strpool);
        out[templates_off..templates_off + templates_blob.len()].copy_from_slice(&templates_blob);

        let checksum = compute_checksum(&out);
        write_u64_le(&mut out, CHECKSUM_OFFSET, checksum);
        out
    }
}

#[derive(Clone, Copy, Default)]
struct RawSlot {
    hash_tag: u32,
    name_off: u32,
    name_len: u16,
    kind_flags: u16,
    file_id: u32,
}

fn build_hash_table(
    symbols: &HashMap<Vec<u8>, PendingSymbol>,
    pool_intern: &mut impl FnMut(&[u8]) -> (u32, u32),
) -> Vec<RawSlot> {
    if symbols.is_empty() {
        return Vec::new();
    }
    let mut ordered: Vec<&PendingSymbol> = symbols.values().collect();
    ordered.sort_by(|a, b| a.key.cmp(&b.key));

    let min_cap = ordered.len().saturating_mul(2).max(8).next_power_of_two();
    let mask = min_cap - 1;
    let mut table = vec![RawSlot::default(); min_cap];

    for sym in ordered {
        let (name_off, name_len) = pool_intern(&sym.key);
        let h = xxh3_64(&sym.key);
        let tag = ((h >> 32) as u32) | 1;
        let mut idx = (h as usize) & mask;
        while table[idx].hash_tag != 0 {
            idx = (idx + 1) & mask;
        }
        table[idx] = RawSlot {
            hash_tag: tag,
            name_off,
            name_len: name_len as u16,
            kind_flags: sym.kind as u16,
            file_id: sym.file_id,
        };
    }
    table
}

fn write_symbol_table(out: &mut [u8], base: usize, table: &[RawSlot]) {
    for (i, slot) in table.iter().enumerate() {
        let off = base + i * SYMBOL_SLOT_SIZE;
        write_u32_le(out, off, slot.hash_tag);
        write_u32_le(out, off + 4, slot.name_off);
        write_u16_le(out, off + 8, slot.name_len);
        write_u16_le(out, off + 10, slot.kind_flags);
        write_u32_le(out, off + 12, slot.file_id);
    }
}

#[inline]
fn align8(n: usize) -> usize {
    (n + 7) & !7
}

#[inline]
fn write_u16_le(buf: &mut [u8], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
}

#[inline]
fn write_u32_le(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

#[inline]
fn write_u64_le(buf: &mut [u8], off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn symbol_index_and_precompile_context_are_send_sync() {
        assert_send_sync::<SymbolIndex>();
        assert_send_sync::<PrecompileContext>();
    }

    #[test]
    fn roundtrip_lookup_and_case_sensitivity() {
        let mut builder = SymbolIndexBuilder::new();
        let f0 = builder.add_file(b"src/Foo.php".to_vec(), 12345, 0xaaaa, 0);
        let f1 = builder.add_file(
            b"src/helpers.php".to_vec(),
            67890,
            0xbbbb,
            FILE_FLAG_CONDITIONAL,
        );
        let f2 = builder.add_file(
            b"src/bootstrap.php".to_vec(),
            99999,
            0xcccc,
            FILE_FLAG_SIDE_EFFECTS,
        );

        assert!(builder.add_class(b"App\\Models\\User", SymbolKind::Class, f0));
        assert!(!builder.add_class(b"app\\models\\user", SymbolKind::Class, f1));
        assert!(builder.add_class(
            b"\\App\\Contracts\\Authenticatable",
            SymbolKind::Interface,
            f0
        ));
        assert!(builder.add_function(b"App\\Helpers\\format_price", f1));
        assert!(builder.add_function(b"global_helper", f1));
        assert!(builder.add_constant(b"App\\Config\\MAX_ITEMS", f1));
        assert!(builder.add_constant(b"GLOBAL_CONST", f1));
        builder.add_eager_file(f2);

        let bytes = builder.build(b"/srv/app", FLAG_AUTHORITATIVE);
        let index = SymbolIndex::from_bytes(bytes.clone()).unwrap();

        assert_eq!(index.file_count(), 3);
        assert!(index.is_authoritative());
        assert!(!index.verify_mtime());
        assert!(!index.has_precompiled());
        assert_eq!(index.lookup_class(b"app\\models\\user"), Some(f0));
        assert_eq!(
            index.lookup_class(b"app\\contracts\\authenticatable"),
            Some(f0)
        );
        assert_eq!(index.lookup_class(b"app\\models\\missing"), None);

        assert_eq!(
            index.lookup_function(b"app\\helpers\\format_price"),
            Some(f1)
        );
        assert_eq!(index.lookup_function(b"global_helper"), Some(f1));
        assert_eq!(index.lookup_function(b"missing_fn"), None);

        let mut buf = [0u8; 128];
        assert_eq!(
            index.lookup_constant(&canonicalize_const_key(b"APP\\CONFIG\\MAX_ITEMS", &mut buf)),
            Some(f1)
        );
        assert_eq!(
            index.lookup_constant(&canonicalize_const_key(b"app\\config\\max_items", &mut buf)),
            None
        );
        assert_eq!(
            index.lookup_constant(&canonicalize_const_key(b"GLOBAL_CONST", &mut buf)),
            Some(f1)
        );
        assert_eq!(
            index.lookup_constant(&canonicalize_const_key(b"global_const", &mut buf)),
            None
        );

        assert_eq!(index.eager_files(), vec![f2]);
        assert_eq!(index.file_abs_path(f0), b"/srv/app/src/Foo.php");
        assert_eq!(index.file_mtime_ns(f1), 67890);

        assert_eq!(bytes, builder.build(b"/srv/app", FLAG_AUTHORITATIVE));
    }

    #[test]
    fn precompiled_template_roundtrips_and_executes_without_source_file() {
        let ctx = PrecompileContext::default_cli();
        let src = br#"<?php
namespace Demo;
class Greeter {
    public function hello(string $who): string {
        return "hi " . strtoupper($who);
    }
}
"#;
        let blob = ctx
            .precompile_source(src, b"/virtual/Greeter.php", true)
            .expect("precompile succeeds");

        let mut builder = SymbolIndexBuilder::new();
        let f0 = builder.add_file_with_template(b"Greeter.php".to_vec(), 1, 2, 0, Some(blob));
        builder.add_class(b"Demo\\Greeter", SymbolKind::Class, f0);
        let bytes = builder.build(b"/virtual", FLAG_AUTHORITATIVE);
        let index = SymbolIndex::from_bytes(bytes).unwrap();
        assert!(index.has_precompiled());
        assert_eq!(index.stats().precompiled_count, 1);

        // Execute in a fresh VM even though `/virtual/Greeter.php` does not exist on disk!
        let _guard = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.set_symbol_index(index);
        vm.capture_output();
        let status = vm.run_direct(r#"$g = new \Demo\Greeter(); echo $g->hello('rust');"#);
        assert_eq!(status, 0);
        assert_eq!(vm.take_output(), b"hi RUST");
    }

    #[test]
    fn rejects_corrupted_checksum_and_bad_magic() {
        let mut builder = SymbolIndexBuilder::new();
        let f0 = builder.add_file(b"a.php".to_vec(), 1, 2, 0);
        builder.add_class(b"A", SymbolKind::Class, f0);
        let mut bytes = builder.build(b"/tmp", 0);

        let mut bad_magic = bytes.clone();
        bad_magic[0] = b'X';
        assert!(SymbolIndex::from_bytes(bad_magic).is_err());

        let last = bytes.len() - 1;
        bytes[last] ^= 0x01;
        assert!(SymbolIndex::from_bytes(bytes).is_err());
    }

    #[test]
    fn open_mmap_roundtrip() {
        let mut builder = SymbolIndexBuilder::new();
        let f0 = builder.add_file(b"A.php".to_vec(), 42, 7, 0);
        builder.add_class(b"A", SymbolKind::Class, f0);
        let bytes = builder.build(b"/tmp", FLAG_AUTHORITATIVE);

        let path =
            std::env::temp_dir().join(format!("php-rs-symidx-test-{}.idx", std::process::id()));
        std::fs::write(&path, &bytes).unwrap();
        let index = SymbolIndex::open(&path).unwrap();
        let _ = std::fs::remove_file(&path);

        assert_eq!(index.lookup_class(b"a"), Some(f0));
        assert_eq!(index.file_abs_path(f0), b"/tmp/A.php");
    }
}
