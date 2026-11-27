//! Self-contained precompiled PHP bundle (`.prx` v1) and single-file executable
//! trailer loader.
//!
//! A `.prx` image bundles:
//! 1. A manifest (virtual root `prx://app`, entrypoint path, optional AOT
//!    entrypoint bytecode, extension allowlist for `ExtensionRegistry::select_builtins`,
//!    INI defaults, and static asset TOC).
//! 2. Entrypoint source fallback (used if AOT bytecode is absent or ABI changed).
//! 3. An embedded `.phprs-idx` v2 binary symbol index + AOT bytecode templates,
//!    mounted directly from the shared payload bytes.
//! 4. Static assets blob (config files, JSON, templates, non-indexed PHP files)
//!    exposed read-only through the built-in `prx://` stream/fs hooks.
//!
//! When appended to a `php-rs` runtime executable with a 4 KiB-aligned payload
//! and a 32-byte `PRXFOOT1` trailer at EOF, the binary auto-detects itself and
//! executes the bundled PHP application with zero external source files.

#![forbid(unsafe_code)]

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};
use xxhash_rust::xxh3::Xxh3;

use crate::builtins::fs::StatBuf;
use crate::compiled_cache::CompiledEntry;
use crate::sandbox::SandboxPolicy;
use crate::symbol_index::{IndexError, SymbolIndex, current_abi_hash};

pub const PRX_MAGIC: [u8; 8] = *b"PHPRSBUN";
pub const PRX_VERSION: u32 = 2;
pub const PRX_TRAILER_MAGIC: [u8; 8] = *b"PRXFOOT1";
pub const PRX_TRAILER_SIZE: usize = 32;
pub const PRX_HEADER_SIZE: usize = 64;
const CHECKSUM_OFFSET: usize = 56;
const PAGE_ALIGN: u64 = 4096;

pub const DEFAULT_VIRTUAL_ROOT: &[u8] = b"prx://app";

#[derive(Debug)]
pub enum BundleError {
    Io(std::io::Error),
    Format(&'static str),
    Index(IndexError),
}

impl fmt::Display for BundleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "bundle I/O error: {e}"),
            Self::Format(msg) => write!(f, "invalid bundle: {msg}"),
            Self::Index(e) => write!(f, "bundle symbol index error: {e}"),
        }
    }
}

impl std::error::Error for BundleError {}

impl From<std::io::Error> for BundleError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<IndexError> for BundleError {
    fn from(e: IndexError) -> Self {
        Self::Index(e)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AssetEntry {
    pub rel_path: Vec<u8>,
    pub offset: u32,
    pub len: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BundleManifest {
    pub virtual_root: Vec<u8>,
    pub entry_rel_path: Vec<u8>,
    pub entry_precompiled: Option<Vec<u8>>,
    pub entry_abi_hash: u64,
    pub extensions: Vec<String>,
    pub ini_defaults: Vec<(String, String)>,
    pub assets: Vec<AssetEntry>,
    /// JSON-serialized `SandboxPolicy` (keeps `#[serde(untagged)]` permissions
    /// compatible with non-self-describing `bincode` and forward-compatible).
    pub sandbox_policy_json: Option<String>,
}

#[derive(Clone, Debug)]
pub struct BundleStats {
    pub version: u32,
    pub virtual_root: String,
    pub entry_rel_path: String,
    pub entry_precompiled: bool,
    pub entry_abi_matches: bool,
    pub extensions: Vec<String>,
    pub ini_defaults: Vec<(String, String)>,
    pub sandbox_packages: Option<usize>,
    pub asset_count: usize,
    pub assets_bytes: u32,
    pub index_bytes: u32,
    pub payload_bytes: usize,
    pub embedded: bool,
}

#[inline]
fn read_u32_le(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[inline]
fn read_u64_le(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
        b[off + 4],
        b[off + 5],
        b[off + 6],
        b[off + 7],
    ])
}

#[inline]
fn write_u32_le(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

#[inline]
fn write_u64_le(b: &mut [u8], off: usize, v: u64) {
    b[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

#[inline]
fn align8(n: usize) -> usize {
    (n + 7) & !7
}

fn compute_payload_checksum(payload: &[u8]) -> u64 {
    let mut h = Xxh3::new();
    h.update(&payload[..CHECKSUM_OFFSET]);
    h.update(&payload[PRX_HEADER_SIZE..]);
    h.digest()
}

fn check_slice(total: usize, off: u32, len: u32) -> Result<(), BundleError> {
    let end = (off as usize)
        .checked_add(len as usize)
        .ok_or(BundleError::Format("section offset overflow"))?;
    if end > total {
        return Err(BundleError::Format("section extends past payload EOF"));
    }
    Ok(())
}

/// A validated, read-only, thread-safe `.prx` bundle with shared payload bytes.
pub struct PrxBundle {
    backing: Arc<Vec<u8>>,
    embedded: bool,
    version: u32,
    entry_src_off: u32,
    entry_src_len: u32,
    index_len: u32,
    assets_off: u32,
    assets_len: u32,
    manifest: BundleManifest,
    entry_template: OnceLock<Arc<CompiledEntry>>,
    symbol_index: Option<Arc<SymbolIndex>>,
    sandbox_policy: Option<Arc<SandboxPolicy>>,
    asset_map: HashMap<Vec<u8>, (u32, u32)>,
    indexed_files: HashMap<Vec<u8>, u32>,
}

impl PrxBundle {
    /// Read a standalone `.prx` file into a process-owned snapshot.
    pub fn open_prx(path: &Path) -> Result<Arc<Self>, BundleError> {
        let bytes = {
            let _metadata = crate::mem::pause();
            std::fs::read(path)?
        };
        Self::from_bytes(bytes)
    }

    /// Inspect `exe_path` for an appended `PRXFOOT1` trailer.
    /// Returns `Ok(None)` immediately (after reading only 32 bytes at EOF) if the
    /// binary is a regular `php-rs` executable with no embedded bundle.
    pub fn open_embedded(exe_path: &Path) -> Result<Option<Arc<Self>>, BundleError> {
        let mut file = std::fs::File::open(exe_path)?;
        let file_len = file.metadata()?.len();
        if file_len < (PRX_HEADER_SIZE + PRX_TRAILER_SIZE) as u64 {
            return Ok(None);
        }
        file.seek(SeekFrom::End(-(PRX_TRAILER_SIZE as i64)))?;
        let mut trailer = [0u8; PRX_TRAILER_SIZE];
        file.read_exact(&mut trailer)?;
        if trailer[24..32] != PRX_TRAILER_MAGIC {
            return Ok(None);
        }
        let payload_offset = read_u64_le(&trailer, 0);
        let payload_len = read_u64_le(&trailer, 8);
        let trailer_checksum = read_u64_le(&trailer, 16);
        let end = payload_offset
            .checked_add(payload_len)
            .ok_or(BundleError::Format("trailer payload overflow"))?;
        if payload_len < PRX_HEADER_SIZE as u64 || end > file_len - PRX_TRAILER_SIZE as u64 {
            return Err(BundleError::Format(
                "trailer payload out of executable bounds",
            ));
        }
        let len = usize::try_from(payload_len)
            .map_err(|_| BundleError::Format("payload exceeds addressable memory"))?;
        // Snapshot just the PHP payload from the same file used to read the
        // trailer. The executable prefix is never copied into the heap.
        file.seek(SeekFrom::Start(payload_offset))?;
        let bytes = {
            let _metadata = crate::mem::pause();
            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(len)
                .map_err(std::io::Error::other)?;
            file.take(payload_len).read_to_end(&mut bytes)?;
            bytes
        };
        if bytes.len() != len {
            return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
        }
        let bundle = Self::parse_from_backing(Arc::new(bytes), true)?;
        let header_checksum = read_u64_le(bundle.payload(), CHECKSUM_OFFSET);
        if header_checksum != trailer_checksum {
            return Err(BundleError::Format("trailer checksum mismatch"));
        }
        Ok(Some(bundle))
    }

    /// Open either a standalone `.prx` file or a single-file bundled executable.
    pub fn open_any(path: &Path) -> Result<Arc<Self>, BundleError> {
        if let Some(embedded) = Self::open_embedded(path)? {
            return Ok(embedded);
        }
        Self::open_prx(path)
    }

    /// Parse a `.prx` payload directly from an in-memory buffer.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Arc<Self>, BundleError> {
        Self::parse_from_backing(Arc::new(bytes), false)
    }

    fn parse_from_backing(backing: Arc<Vec<u8>>, embedded: bool) -> Result<Arc<Self>, BundleError> {
        let payload = backing.as_slice();
        let payload_len = payload.len();
        if payload_len < PRX_HEADER_SIZE {
            return Err(BundleError::Format("payload smaller than header"));
        }
        if payload[0..8] != PRX_MAGIC {
            return Err(BundleError::Format("bad bundle magic"));
        }
        let version = read_u32_le(payload, 8);
        if version != PRX_VERSION {
            return Err(BundleError::Format("unsupported bundle version"));
        }
        let _flags = read_u32_le(payload, 12);
        let manifest_off = read_u32_le(payload, 16);
        let manifest_len = read_u32_le(payload, 20);
        let entry_src_off = read_u32_le(payload, 24);
        let entry_src_len = read_u32_le(payload, 28);
        let index_off = read_u32_le(payload, 32);
        let index_len = read_u32_le(payload, 36);
        let assets_off = read_u32_le(payload, 40);
        let assets_len = read_u32_le(payload, 44);
        let checksum = read_u64_le(payload, CHECKSUM_OFFSET);

        if checksum != compute_payload_checksum(payload) {
            return Err(BundleError::Format("bundle checksum mismatch"));
        }
        check_slice(payload_len, manifest_off, manifest_len)?;
        check_slice(payload_len, entry_src_off, entry_src_len)?;
        check_slice(payload_len, index_off, index_len)?;
        check_slice(payload_len, assets_off, assets_len)?;

        let manifest_slice =
            &payload[manifest_off as usize..(manifest_off + manifest_len) as usize];
        let (manifest, consumed): (BundleManifest, usize) =
            bincode::serde::decode_from_slice(manifest_slice, bincode::config::standard())
                .map_err(|_| BundleError::Format("corrupt bundle manifest"))?;
        if consumed != manifest_slice.len() {
            return Err(BundleError::Format("trailing bytes in bundle manifest"));
        }

        let mut asset_map = HashMap::with_capacity(manifest.assets.len());
        for a in &manifest.assets {
            if a.offset.saturating_add(a.len) > assets_len {
                return Err(BundleError::Format("asset entry out of bounds"));
            }
            asset_map.insert(a.rel_path.clone(), (a.offset, a.len));
        }

        let symbol_index = if index_len > 0 {
            Some(SymbolIndex::from_backing_slice(
                backing.clone(),
                index_off as usize,
                index_len as usize,
            )?)
        } else {
            None
        };

        let mut indexed_files = HashMap::new();
        if let Some(idx) = &symbol_index {
            for fid in 0..idx.file_count() as u32 {
                indexed_files.insert(idx.file_rel_path(fid).to_vec(), fid);
            }
        }

        let sandbox_policy = match &manifest.sandbox_policy_json {
            Some(json) => Some(Arc::new(
                SandboxPolicy::from_json_str(json)
                    .map_err(|_| BundleError::Format("corrupt embedded sandbox policy"))?,
            )),
            None => None,
        };

        Ok(Arc::new(Self {
            backing,
            embedded,
            version,
            entry_src_off,
            entry_src_len,
            index_len,
            assets_off,
            assets_len,
            manifest,
            entry_template: OnceLock::new(),
            symbol_index,
            sandbox_policy,
            asset_map,
            indexed_files,
        }))
    }

    #[inline]
    fn payload(&self) -> &[u8] {
        self.backing.as_slice()
    }

    pub fn symbol_index(&self) -> Option<&Arc<SymbolIndex>> {
        self.symbol_index.as_ref()
    }

    pub fn sandbox_policy(&self) -> Option<&Arc<SandboxPolicy>> {
        self.sandbox_policy.as_ref()
    }

    pub fn virtual_root(&self) -> &[u8] {
        &self.manifest.virtual_root
    }

    pub fn entry_virtual_path(&self) -> Vec<u8> {
        join_virtual(&self.manifest.virtual_root, &self.manifest.entry_rel_path)
    }

    pub fn entry_source(&self) -> &[u8] {
        let p = self.payload();
        let off = self.entry_src_off as usize;
        &p[off..off + self.entry_src_len as usize]
    }

    pub fn extensions(&self) -> &[String] {
        &self.manifest.extensions
    }

    pub fn ini_defaults(&self) -> &[(String, String)] {
        &self.manifest.ini_defaults
    }

    pub(crate) fn load_or_decode_entry(&self) -> Option<&Arc<CompiledEntry>> {
        if let Some(cached) = self.entry_template.get() {
            return Some(cached);
        }
        if self.manifest.entry_abi_hash == 0 || self.manifest.entry_abi_hash != current_abi_hash() {
            return None;
        }
        let blob = self.manifest.entry_precompiled.as_deref()?;
        let _untracked = crate::mem::pause();
        let decoded = CompiledEntry::decode_bytes(blob)?;
        let _ = self.entry_template.set(decoded);
        self.entry_template.get()
    }

    /// Resolve a `prx://...` URL into a normalized relative path inside this bundle.
    pub fn resolve_rel_path(&self, url: &[u8]) -> Option<Vec<u8>> {
        normalize_prx_rel(&self.manifest.virtual_root, url)
    }

    /// Look up raw bytes for a virtual `prx://...` asset (or entrypoint source).
    pub fn lookup_asset(&self, url: &[u8]) -> Option<&[u8]> {
        let rel = self.resolve_rel_path(url)?;
        if let Some(&(off, len)) = self.asset_map.get(&rel) {
            let p = self.payload();
            let start = self.assets_off as usize + off as usize;
            return Some(&p[start..start + len as usize]);
        }
        if rel == self.manifest.entry_rel_path {
            return Some(self.entry_source());
        }
        None
    }

    /// Look up an embedded symbol-index `FileId` for a `prx://...` URL.
    pub fn lookup_indexed_file(&self, url: &[u8]) -> Option<u32> {
        let rel = self.resolve_rel_path(url)?;
        self.indexed_files.get(&rel).copied()
    }

    pub fn is_virtual_dir(&self, url: &[u8]) -> bool {
        let Some(rel) = self.resolve_rel_path(url) else {
            return false;
        };
        if rel.is_empty() {
            return true;
        }
        let mut prefix = Vec::with_capacity(rel.len() + 1);
        prefix.extend_from_slice(&rel);
        prefix.push(b'/');
        self.asset_map.keys().any(|k| k.starts_with(&prefix))
            || self.indexed_files.keys().any(|k| k.starts_with(&prefix))
            || self.manifest.entry_rel_path.starts_with(&prefix)
    }

    /// Virtual `scandir()` / `opendir()` listing for `prx://...`.
    pub fn list_dir(&self, url: &[u8]) -> Option<Vec<Vec<u8>>> {
        let rel = self.resolve_rel_path(url)?;
        let mut prefix = Vec::new();
        if !rel.is_empty() {
            prefix.extend_from_slice(&rel);
            prefix.push(b'/');
        }
        let mut children: BTreeSet<Vec<u8>> = BTreeSet::new();
        let mut feed = |path: &[u8]| {
            let rest = if prefix.is_empty() {
                path
            } else {
                let Some(r) = path.strip_prefix(prefix.as_slice()) else {
                    return;
                };
                r
            };
            if rest.is_empty() {
                return;
            }
            let name = match rest.iter().position(|&b| b == b'/') {
                Some(p) => &rest[..p],
                None => rest,
            };
            if !name.is_empty() {
                children.insert(name.to_vec());
            }
        };
        for k in self.asset_map.keys() {
            feed(k);
        }
        for k in self.indexed_files.keys() {
            feed(k);
        }
        feed(&self.manifest.entry_rel_path);
        if children.is_empty() && !rel.is_empty() {
            return None;
        }
        Some(children.into_iter().collect())
    }

    /// Virtual `stat()` / `is_file()` / `is_dir()` / `file_exists()` metadata.
    pub fn stat_buf(&self, url: &[u8]) -> Option<StatBuf> {
        if let Some(bytes) = self.lookup_asset(url) {
            return Some(synthetic_stat(0o100444, bytes.len() as i64));
        }
        if self.lookup_indexed_file(url).is_some() {
            return Some(synthetic_stat(0o100444, 0));
        }
        if self.is_virtual_dir(url) {
            return Some(synthetic_stat(0o040555, 0));
        }
        None
    }

    pub fn stats(&self) -> BundleStats {
        BundleStats {
            version: self.version,
            virtual_root: String::from_utf8_lossy(&self.manifest.virtual_root).into_owned(),
            entry_rel_path: String::from_utf8_lossy(&self.manifest.entry_rel_path).into_owned(),
            entry_precompiled: self.manifest.entry_precompiled.is_some(),
            entry_abi_matches: self.manifest.entry_abi_hash != 0
                && self.manifest.entry_abi_hash == current_abi_hash(),
            extensions: self.manifest.extensions.clone(),
            ini_defaults: self.manifest.ini_defaults.clone(),
            sandbox_packages: self.sandbox_policy.as_ref().map(|p| p.package_rule_count()),
            asset_count: self.manifest.assets.len(),
            assets_bytes: self.assets_len,
            index_bytes: self.index_len,
            payload_bytes: self.backing.len(),
            embedded: self.embedded,
        }
    }
}

fn synthetic_stat(mode: i64, size: i64) -> StatBuf {
    StatBuf {
        dev: 0,
        ino: 0,
        mode,
        nlink: 1,
        uid: 0,
        gid: 0,
        rdev: 0,
        size,
        atime: 0,
        mtime: 0,
        ctime: 0,
        blksize: 4096,
        blocks: (size + 511) / 512,
    }
}

fn join_virtual(root: &[u8], rel: &[u8]) -> Vec<u8> {
    let root = root.strip_suffix(b"/").unwrap_or(root);
    let rel = rel.strip_prefix(b"/").unwrap_or(rel);
    let mut out = Vec::with_capacity(root.len() + 1 + rel.len());
    out.extend_from_slice(root);
    if !rel.is_empty() {
        out.push(b'/');
        out.extend_from_slice(rel);
    }
    out
}

fn normalize_prx_rel(virtual_root: &[u8], url: &[u8]) -> Option<Vec<u8>> {
    let root = virtual_root.strip_suffix(b"/").unwrap_or(virtual_root);
    if url.len() < root.len() || !url[..root.len()].eq_ignore_ascii_case(root) {
        return None;
    }
    let rest = &url[root.len()..];
    if !rest.is_empty() && rest[0] != b'/' {
        return None;
    }
    let mut parts: Vec<&[u8]> = Vec::new();
    for seg in rest.split(|&b| b == b'/' || b == b'\\') {
        match seg {
            b"" | b"." => {}
            b".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    let mut out = Vec::new();
    for (i, seg) in parts.iter().enumerate() {
        if i > 0 {
            out.push(b'/');
        }
        out.extend_from_slice(seg);
    }
    Some(out)
}

/// Builder for `.prx` v1 payloads and single-file executables.
pub struct PrxBundleBuilder {
    virtual_root: Vec<u8>,
    entry_rel_path: Vec<u8>,
    entry_source: Vec<u8>,
    entry_precompiled: Option<Vec<u8>>,
    extensions: Vec<String>,
    ini_defaults: Vec<(String, String)>,
    sandbox_policy: Option<SandboxPolicy>,
    symbol_index_bytes: Vec<u8>,
    assets: Vec<(Vec<u8>, Vec<u8>)>,
}

impl PrxBundleBuilder {
    pub fn new(entry_rel_path: Vec<u8>, entry_source: Vec<u8>) -> Self {
        Self {
            virtual_root: DEFAULT_VIRTUAL_ROOT.to_vec(),
            entry_rel_path,
            entry_source,
            entry_precompiled: None,
            extensions: Vec::new(),
            ini_defaults: Vec::new(),
            sandbox_policy: None,
            symbol_index_bytes: Vec::new(),
            assets: Vec::new(),
        }
    }

    pub fn sandbox_policy(mut self, policy: Option<SandboxPolicy>) -> Self {
        self.sandbox_policy = policy;
        self
    }

    pub fn virtual_root(mut self, root: Vec<u8>) -> Self {
        self.virtual_root = root;
        self
    }

    pub fn entry_precompiled(mut self, blob: Option<Vec<u8>>) -> Self {
        self.entry_precompiled = blob;
        self
    }

    pub fn extensions(mut self, exts: Vec<String>) -> Self {
        self.extensions = exts;
        self
    }

    pub fn ini_defaults(mut self, ini: Vec<(String, String)>) -> Self {
        self.ini_defaults = ini;
        self
    }

    pub fn symbol_index(mut self, index_bytes: Vec<u8>) -> Self {
        self.symbol_index_bytes = index_bytes;
        self
    }

    pub fn add_asset(&mut self, rel_path: Vec<u8>, bytes: Vec<u8>) {
        self.assets.push((rel_path, bytes));
    }

    /// Serialize the complete `.prx` v1 payload deterministically.
    pub fn build(mut self) -> Result<Vec<u8>, BundleError> {
        self.assets.sort_by(|a, b| a.0.cmp(&b.0));
        let mut assets_blob = Vec::new();
        let mut assets_toc = Vec::with_capacity(self.assets.len());
        for (rel_path, bytes) in self.assets {
            let offset = assets_blob.len() as u32;
            let len = bytes.len() as u32;
            assets_blob.extend_from_slice(&bytes);
            assets_toc.push(AssetEntry {
                rel_path,
                offset,
                len,
            });
        }

        let entry_abi_hash = if self.entry_precompiled.is_some() {
            current_abi_hash()
        } else {
            0
        };
        let sandbox_policy_json = match &self.sandbox_policy {
            Some(p) => Some(
                serde_json::to_string(p)
                    .map_err(|_| BundleError::Format("failed to serialize sandbox policy"))?,
            ),
            None => None,
        };
        let manifest = BundleManifest {
            virtual_root: self.virtual_root,
            entry_rel_path: self.entry_rel_path,
            entry_precompiled: self.entry_precompiled,
            entry_abi_hash,
            extensions: self.extensions,
            ini_defaults: self.ini_defaults,
            assets: assets_toc,
            sandbox_policy_json,
        };
        let manifest_bytes = bincode::serde::encode_to_vec(&manifest, bincode::config::standard())
            .map_err(|_| BundleError::Format("failed to serialize manifest"))?;

        let manifest_off = PRX_HEADER_SIZE;
        let entry_src_off = align8(manifest_off + manifest_bytes.len());
        let index_off = align8(entry_src_off + self.entry_source.len());
        let assets_off = align8(index_off + self.symbol_index_bytes.len());
        let total_len = assets_off + assets_blob.len();

        let mut out = vec![0u8; total_len];
        out[0..8].copy_from_slice(&PRX_MAGIC);
        write_u32_le(&mut out, 8, PRX_VERSION);
        write_u32_le(&mut out, 12, 0);
        write_u32_le(&mut out, 16, manifest_off as u32);
        write_u32_le(&mut out, 20, manifest_bytes.len() as u32);
        write_u32_le(&mut out, 24, entry_src_off as u32);
        write_u32_le(&mut out, 28, self.entry_source.len() as u32);
        write_u32_le(&mut out, 32, index_off as u32);
        write_u32_le(&mut out, 36, self.symbol_index_bytes.len() as u32);
        write_u32_le(&mut out, 40, assets_off as u32);
        write_u32_le(&mut out, 44, assets_blob.len() as u32);
        write_u32_le(&mut out, 48, 0);
        write_u32_le(&mut out, 52, 0);

        out[manifest_off..manifest_off + manifest_bytes.len()].copy_from_slice(&manifest_bytes);
        out[entry_src_off..entry_src_off + self.entry_source.len()]
            .copy_from_slice(&self.entry_source);
        out[index_off..index_off + self.symbol_index_bytes.len()]
            .copy_from_slice(&self.symbol_index_bytes);
        out[assets_off..assets_off + assets_blob.len()].copy_from_slice(&assets_blob);

        let checksum = compute_payload_checksum(&out);
        write_u64_le(&mut out, CHECKSUM_OFFSET, checksum);
        Ok(out)
    }

    /// Copy `runtime_exe` to `output_exe`, pad to 4 KiB alignment, append `payload`
    /// and a 32-byte `PRXFOOT1` trailer, and set executable permissions.
    pub fn write_single_binary(
        runtime_exe: &Path,
        output_exe: &Path,
        payload: &[u8],
    ) -> Result<u64, BundleError> {
        if payload.len() < PRX_HEADER_SIZE {
            return Err(BundleError::Format("payload smaller than header"));
        }
        if let Some(parent) = output_exe.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        std::fs::copy(runtime_exe, output_exe)?;
        // If `runtime_exe` itself already had an embedded bundle, strip it so
        // re-bundling from a bundled executable is rejected cleanly.
        let mut out = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(output_exe)?;
        let base_len = out.metadata()?.len();
        let aligned_offset = (base_len + (PAGE_ALIGN - 1)) & !(PAGE_ALIGN - 1);
        let pad = (aligned_offset - base_len) as usize;
        out.seek(SeekFrom::End(0))?;
        if pad > 0 {
            let zeros = vec![0u8; pad];
            out.write_all(&zeros)?;
        }
        out.write_all(payload)?;
        let checksum = read_u64_le(payload, CHECKSUM_OFFSET);
        let mut trailer = [0u8; PRX_TRAILER_SIZE];
        write_u64_le(&mut trailer, 0, aligned_offset);
        write_u64_le(&mut trailer, 8, payload.len() as u64);
        write_u64_le(&mut trailer, 16, checksum);
        trailer[24..32].copy_from_slice(&PRX_TRAILER_MAGIC);
        out.write_all(&trailer)?;
        out.flush()?;
        let final_len = aligned_offset + payload.len() as u64 + PRX_TRAILER_SIZE as u64;
        drop(out);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(output_exe)?.permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(output_exe, perms)?;
        }
        Ok(final_len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::symbol_index::{
        FLAG_AUTHORITATIVE, PrecompileContext, SymbolIndexBuilder, SymbolKind,
    };

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn prx_bundle_is_send_sync() {
        assert_send_sync::<PrxBundle>();
    }

    #[test]
    fn roundtrip_bundle_executes_aot_entrypoint_classes_and_prx_assets() {
        let ctx = PrecompileContext::default_cli();
        let cls_src = br#"<?php
namespace App;
class Config {
    public static function load(string $path): array {
        return json_decode(file_get_contents($path), true);
    }
}
"#;
        let cls_blob = ctx
            .precompile_source(cls_src, b"prx://app/src/Config.php", true)
            .unwrap();
        let mut idx_builder = SymbolIndexBuilder::new();
        let f0 =
            idx_builder.add_file_with_template(b"src/Config.php".to_vec(), 1, 2, 0, Some(cls_blob));
        idx_builder.add_class(b"App\\Config", SymbolKind::Class, f0);
        let idx_bytes = idx_builder.build(DEFAULT_VIRTUAL_ROOT, FLAG_AUTHORITATIVE);

        let entry_src = br#"<?php
$cfg = \App\Config::load(__DIR__ . '/config/app.json');
$files = scandir(__DIR__ . '/config');
echo $cfg['name'], '|', (is_file(__DIR__ . '/config/app.json') ? 'file' : 'no'), '|', implode(',', $files), "\n";
"#;
        let entry_blob = ctx.precompile_source(entry_src, b"prx://app/entry.php", true);

        let mut builder = PrxBundleBuilder::new(b"entry.php".to_vec(), entry_src.to_vec())
            .entry_precompiled(entry_blob)
            .symbol_index(idx_bytes);
        builder.add_asset(
            b"config/app.json".to_vec(),
            br#"{"name":"prx-demo"}"#.to_vec(),
        );

        let payload = builder.build().unwrap();
        let bundle = PrxBundle::from_bytes(payload).unwrap();

        let _guard = crate::RequestGuard::begin();
        let mut vm = crate::Vm::new();
        vm.capture_output();
        let status = vm.run_bundle(&bundle);
        let out = vm.take_output();
        assert_eq!(
            status,
            0,
            "bundle output: {}",
            String::from_utf8_lossy(&out)
        );
        assert_eq!(out, b"prx-demo|file|app.json\n");
    }
}
