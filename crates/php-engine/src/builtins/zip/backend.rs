//! A slot keeps its original directory entry until commit. Deletions leave
//! holes so PHP indices and FL_UNCHANGED remain stable across mutations.

use std::cell::Cell;
use std::collections::HashMap;
use std::fs::{self, File};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use super::{
    ZIP_CHECKCONS, ZIP_CREATE, ZIP_EXCL, ZIP_FL_OPEN_FILE_NOW, ZIP_FL_OVERWRITE, ZIP_FL_UNCHANGED,
    ZIP_RDONLY, ZIP_TRUNCATE, codec, format,
};

pub(super) type Error = (i32, i32);
pub(super) type Result<T> = std::result::Result<T, Error>;

pub(super) fn system(code: i32) -> impl Fn(std::io::Error) -> Error {
    move |e| (code, e.raw_os_error().unwrap_or(0))
}

pub(super) fn message((code, sys): Error) -> String {
    let msg = match code {
        0 => "No error",
        1 => "Multi-disk zip archives not supported",
        2 => "Renaming temporary file failed",
        3 => "Closing zip archive failed",
        4 => "Seek error",
        5 => "Read error",
        6 => "Write error",
        7 => "CRC error",
        9 => "No such file",
        10 => "File already exists",
        11 => "Can't open file",
        12 => "Failure to create temporary file",
        13 => "Zlib error",
        14 => "Malloc failure",
        15 => "Entry has been changed",
        16 => "Compression method not supported",
        17 => "Premature end of file",
        18 => "Invalid argument",
        19 => "Not a zip archive",
        20 => "Internal error",
        21 => "Zip archive inconsistent",
        22 => "Can't remove file",
        23 => "Entry has been deleted",
        24 => "Encryption method not supported",
        25 => "Read-only archive",
        26 => "No password provided",
        27 => "Wrong password provided",
        28 => "Operation not supported",
        29 => "Resource still in use",
        31 => "Compressed data invalid",
        32 => "Operation cancelled",
        33 => "Unexpected length of data",
        35 => "Truncated zip archive",
        _ => "Unknown error",
    };
    if sys != 0 {
        format!("{msg}: {}", super::super::streams::os_error_text(sys))
    } else {
        msg.to_string()
    }
}

pub(super) fn c_bytes(s: &[u8]) -> &[u8] {
    s.split(|&b| b == 0).next().unwrap_or_default()
}

fn decode(s: &[u8], flags: u32, utf8: bool) -> Vec<u8> {
    if flags & 64 != 0
        || utf8
        || (flags & 128 == 0 && std::str::from_utf8(s).is_ok())
        || s.is_ascii()
    {
        return s.to_vec();
    }
    const HIGH: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";
    s.iter()
        .map(|&b| {
            if b < 128 {
                b as char
            } else {
                HIGH.chars().nth((b - 128) as usize).unwrap()
            }
        })
        .collect::<String>()
        .into_bytes()
}

#[derive(Clone)]
pub(super) enum Source {
    // A compression or encryption setter can create directory metadata
    // for an undone addition without supplying a replacement payload.
    Missing,
    Packed {
        file: Rc<File>,
        offset: u64,
    },
    Bytes(Rc<[u8]>),
    Path {
        path: PathBuf,
        file: Option<Rc<File>>,
        start: u64,
        unchecked: bool,
        mode: u32,
    },
}

#[derive(Clone)]
pub(super) struct Entry {
    pub source: Source,
    pub name: Vec<u8>,
    pub comment: Vec<u8>,
    pub utf8: bool,
    pub cp437: bool,
    pub dos_time: Option<u32>,
    pub mtime: i64,
    pub size: u64,
    pub compressed: u64,
    pub crc: u32,
    pub method: i32,
    pub level: u32,
    pub encryption: u16,
    pub password: Option<Vec<u8>>,
    pub opsys: u8,
    pub attributes: u32,
    pub internal: u16,
    pub flags: u16,
    pub version: u16,
    pub made_by: u8,
    pub local_extra: Vec<u8>,
    pub central_extra: Vec<u8>,
    pub ae2: bool,
    pub recode: bool,
    pub compression_set: bool,
    pub encryption_set: bool,
    pub attributes_set: bool,
}

impl Entry {
    fn new(source: Source, size: u64, mtime: i64, mode: u32) -> Self {
        Self {
            source,
            name: vec![],
            comment: vec![],
            utf8: false,
            cp437: false,
            dos_time: None,
            mtime,
            size,
            compressed: size,
            crc: 0,
            method: -1,
            level: 0,
            encryption: 0,
            password: None,
            opsys: 3,
            attributes: mode << 16,
            internal: 0,
            flags: 0,
            version: 20,
            made_by: 63,
            local_extra: vec![],
            central_extra: vec![],
            ae2: false,
            recode: true,
            compression_set: false,
            encryption_set: false,
            attributes_set: false,
        }
    }
    pub fn name(&self, flags: u32) -> Vec<u8> {
        decode(
            &self.name,
            if self.cp437 { flags | 128 } else { flags },
            self.utf8,
        )
    }
}

pub(super) struct Stat {
    pub name: Vec<u8>,
    pub index: u64,
    pub crc: u32,
    pub size: u64,
    pub mtime: i64,
    pub comp_size: u64,
    pub comp_method: u16,
    pub encryption_method: u16,
}

#[derive(Default)]
pub(super) struct Slot {
    pub original: Option<Rc<Entry>>,
    pub current: Option<Rc<Entry>>,
    // Undoing an addition leaves an empty, non-deleted slot. Its index
    // survives until close, even though it has no source to write.
    pub deleted: bool,
}
impl Slot {
    fn get(&self, flags: u32) -> Option<&Entry> {
        if flags & ZIP_FL_UNCHANGED != 0 {
            self.original.as_deref()
        } else {
            self.current.as_deref()
        }
    }
    fn dirty(&self) -> bool {
        if self.deleted {
            return true;
        }
        match (&self.original, &self.current) {
            // Renaming a member or editing its comment or attributes can
            // be undone by setting the original value. A replacement
            // source, explicit time or codec request still requires a write.
            (Some(a), Some(b)) => {
                !Rc::ptr_eq(a, b)
                    && (b.recode
                        || b.dos_time != a.dos_time
                        || b.attributes_set
                        || b.name != a.name
                        || b.comment != a.comment)
            }
            (None, None) => false,
            _ => true,
        }
    }
}

pub(super) struct State {
    pub error: Cell<Error>,
    pub password: Option<Vec<u8>>,
    path: PathBuf,
    slots: Vec<Slot>,
    names: HashMap<Vec<u8>, usize>,
    comment: Vec<u8>,
    original_comment: Vec<u8>,
    flags: u32,
    original_flags: u32,
    truncate: bool,
}

const READONLY: u32 = 2;
const TORRENT: u32 = 4;
pub(super) const WANT_TORRENT: u32 = 8;
const KEEP_EMPTY: u32 = 16;
// NOCASE, NODIR, ENC_RAW and ENC_STRICT force a directory scan.
const SCAN_NAME: u32 = 1 | 2 | 64 | 128;

impl State {
    pub fn open(path: &Path, flags: i32) -> Result<Self> {
        let readonly = flags & ZIP_RDONLY != 0;
        let truncate = flags & ZIP_TRUNCATE != 0;
        if readonly && truncate {
            return Err((25, 0));
        }
        let (entries, comment, torrent) = match path.metadata() {
            Ok(m) if !m.is_file() => return Err((28, 0)),
            Ok(_) if flags & ZIP_EXCL != 0 => return Err((10, 0)),
            Ok(_) if truncate => (vec![], vec![], false),
            Ok(_) => format::open(
                File::open(path).map_err(system(11))?,
                flags & ZIP_CHECKCONS != 0,
            )?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if flags & ZIP_CREATE == 0 {
                    return Err((9, 0));
                }
                (vec![], vec![], false)
            }
            Err(e) => return Err(system(11)(e)),
        };
        let names = entries
            .iter()
            .enumerate()
            .rev()
            .map(|(i, e)| (e.name(0), i))
            .collect();
        let slots = entries
            .into_iter()
            .map(|e| {
                let e = Rc::new(e);
                Slot {
                    original: Some(e.clone()),
                    current: Some(e),
                    deleted: false,
                }
            })
            .collect();
        let mut archive_flags = if readonly { READONLY } else { 0 };
        if torrent {
            archive_flags |= TORRENT;
        }
        Ok(Self {
            path: path.into(),
            slots,
            names,
            original_comment: comment.clone(),
            comment,
            flags: archive_flags,
            original_flags: archive_flags,
            truncate,
            error: Cell::new((0, 0)),
            password: None,
        })
    }
    pub fn count(&self) -> i64 {
        self.slots.len() as i64
    }
    fn fail(&self, code: i32) -> bool {
        self.error.set((code, 0));
        false
    }
    fn writable(&self) -> bool {
        self.flags & READONLY == 0 || self.fail(25)
    }
    fn entry(&self, index: u64, flags: u32) -> Option<&Entry> {
        let slot = self.slots.get(index as usize);
        let e = slot.and_then(|s| s.get(flags));
        if e.is_none() {
            self.fail(
                if slot.is_some_and(|s| s.original.is_some()) && flags & ZIP_FL_UNCHANGED == 0 {
                    23
                } else {
                    18
                },
            );
        }
        e
    }
    fn edit(&mut self, index: u64) -> Option<&mut Entry> {
        self.entry(index, 0)?;
        if !self.writable() {
            return None;
        }
        self.slots[index as usize]
            .current
            .as_mut()
            .map(Rc::make_mut)
    }
    // Codec setters address an allocated slot, even after deletion. The
    // metadata remains accessible by index without reviving the name or
    // including the deleted member in the archive written at close.
    fn edit_codec(&mut self, index: u64, unsupported: Option<i32>) -> Option<&mut Entry> {
        if self.slots.get(index as usize).is_none() {
            self.fail(18);
            return None;
        }
        if !self.writable() {
            return None;
        }
        if let Some(code) = unsupported {
            self.fail(code);
            return None;
        }
        let slot = &mut self.slots[index as usize];
        let entry = slot.current.get_or_insert_with(|| {
            slot.original
                .clone()
                .unwrap_or_else(|| Rc::new(Entry::new(Source::Missing, 0, 0, 0o100666)))
        });
        Some(Rc::make_mut(entry))
    }
    fn find(&self, name: &[u8], flags: u32) -> Option<usize> {
        let name = c_bytes(name);
        // Exact lookups are also used to check every insertion for duplicates.
        if flags & (SCAN_NAME | ZIP_FL_UNCHANGED) == 0 {
            return self.names.get(name).copied();
        }
        self.slots.iter().position(|slot| {
            let Some(e) = slot.get(flags) else {
                return false;
            };
            let decoded;
            let mut candidate = if flags & 64 != 0 || e.utf8 || e.name.is_ascii() {
                &e.name[..]
            } else {
                decoded = e.name(flags);
                &decoded
            };
            if flags & 2 != 0 {
                candidate = candidate.rsplit(|b| *b == b'/').next().unwrap_or_default();
            }
            if flags & 1 != 0 {
                candidate.eq_ignore_ascii_case(name)
            } else {
                candidate == name
            }
        })
    }
    pub fn locate(&self, name: &[u8], flags: u32) -> i64 {
        match self.find(name, flags) {
            Some(i) => {
                // A successful linear scan clears the previous archive
                // error. Exact hash lookups leave it in place.
                if flags & SCAN_NAME != 0 {
                    self.error.set((0, 0));
                }
                i as i64
            }
            None => {
                self.fail(9);
                -1
            }
        }
    }
    pub fn stat_name(&self, name: &[u8], flags: u32) -> Option<Stat> {
        let i = self.locate(name, flags);
        if i < 0 {
            return None;
        }
        self.stat(i as u64, flags)
    }
    pub fn stat(&self, index: u64, flags: u32) -> Option<Stat> {
        let e = self.entry(index, flags)?;
        let enc = if matches!(e.source, Source::Packed { .. } | Source::Missing) {
            e.encryption
        } else {
            0
        };
        Some(Stat {
            name: e.name(flags),
            index,
            size: e.size,
            mtime: e.mtime,
            crc: e.crc,
            comp_size: if matches!(e.source, Source::Path { .. }) && e.method == 0 {
                e.size
            } else {
                e.compressed
            },
            comp_method: if matches!(e.source, Source::Missing) {
                e.method as u16
            } else {
                e.method.max(0) as u16
            },
            encryption_method: enc,
        })
    }
    pub fn reader(&self, index: u64, flags: u32) -> Option<codec::Reader> {
        let e = self.entry(index, flags)?;
        if (flags & ZIP_FL_UNCHANGED == 0 && self.slots[index as usize].deleted)
            || matches!(e.source, Source::Path { .. })
            || (flags & (4 | 32) != 0 && matches!(e.source, Source::Bytes(_)))
        {
            self.fail(15);
            return None;
        }
        let source = if matches!(e.source, Source::Packed { .. }) {
            self.slots[index as usize].original.as_deref()?
        } else {
            e
        };
        codec::Reader::open_member(source, flags, self.password.as_deref())
            .map_err(|err| self.error.set(err))
            .ok()
    }
    pub fn add_bytes(&mut self, name: &[u8], bytes: Vec<u8>, dir: bool, flags: u32) -> i64 {
        let size = bytes.len() as u64;
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let e = Entry::new(
            Source::Bytes(bytes.into()),
            size,
            time,
            if dir { 0o40777 } else { 0o100666 },
        );
        self.add(name, e, None, flags)
    }
    pub fn add_file(
        &mut self,
        path: &Path,
        name: &[u8],
        start: u64,
        len: i64,
        replace: i64,
        flags: u32,
    ) -> i64 {
        let Ok(meta) = path.metadata() else {
            self.fail(11);
            return -1;
        };
        if len < -2 || start > meta.len() || (len > 0 && len as u64 > meta.len() - start) {
            self.fail(18);
            return -1;
        }
        let file = if flags & ZIP_FL_OPEN_FILE_NOW != 0 {
            let Ok(f) = File::open(path) else {
                self.fail(11);
                return -1;
            };
            Some(Rc::new(f))
        } else {
            None
        };
        let size = if len == -2 {
            0
        } else if len > 0 {
            len as u64
        } else {
            meta.len() - start
        };
        let source = Source::Path {
            path: path.into(),
            file,
            start,
            unchecked: len == -2,
            mode: meta.mode(),
        };
        let mut e = Entry::new(source, size, meta.mtime(), 0o100666);
        e.compressed = 0;
        self.add(name, e, usize::try_from(replace).ok(), flags)
    }
    fn add(&mut self, name: &[u8], mut entry: Entry, replace: Option<usize>, flags: u32) -> i64 {
        if replace.is_some_and(|i| self.entry(i as u64, 0).is_none()) || !self.writable() {
            return -1;
        }
        let name = c_bytes(name);
        let index = if let Some(i) = replace {
            i
        } else {
            if name.len() > 65535
                || flags & 6144 == 6144
                || (flags & 2048 != 0 && std::str::from_utf8(name).is_err())
            {
                self.fail(18);
                return -1;
            }
            entry.name = name.to_vec();
            entry.cp437 = flags & 4096 != 0;
            entry.utf8 = flags & 4096 == 0 && !name.is_ascii() && std::str::from_utf8(name).is_ok();
            if let Some(i) = self.find(&entry.name(0), 0) {
                if flags & ZIP_FL_OVERWRITE == 0 {
                    self.fail(10);
                    return -1;
                }
                i
            } else {
                self.slots.push(Slot::default());
                self.slots.len() - 1
            }
        };
        let slot = &mut self.slots[index];
        if let Some(old) = slot.current.as_ref().or(slot.original.as_ref()) {
            entry.name.clone_from(&old.name);
            entry.utf8 = old.utf8;
            entry.cp437 = old.cp437;
            entry.comment.clone_from(&old.comment);
            // Replacing the payload starts with the new source's encryption.
            // Only an explicit setter in this transaction applies to it.
            if old.encryption_set {
                entry.encryption_set = true;
                entry.encryption = old.encryption;
                entry.password.clone_from(&old.password);
            }
            // Until close, stat and attribute queries still see the original
            // directory metadata. Explicit setters survive replacement.
            // Bit 1 tells the LZMA reader whether to expect an end marker.
            // The writer computes fresh flags for the replacement at close.
            entry.flags = old.flags & 2;
            entry.method = old.method;
            entry.compression_set = old.compression_set;
            entry.level = old.level;
            entry.opsys = old.opsys;
            entry.attributes = old.attributes;
            entry.attributes_set = old.attributes_set;
        }
        self.names.insert(entry.name(0), index);
        slot.current = Some(Rc::new(entry));
        self.error.set((0, 0));
        index as i64
    }
    pub fn comment(&self, flags: u32) -> Vec<u8> {
        decode(
            if flags & ZIP_FL_UNCHANGED != 0 {
                &self.original_comment
            } else {
                &self.comment
            },
            flags,
            false,
        )
    }
    pub fn set_comment(&mut self, comment: Vec<u8>) -> bool {
        if !self.writable() {
            return false;
        }
        if std::str::from_utf8(&comment).is_err()
            || comment.iter().any(|&c| c < 32 && !matches!(c, 9 | 10 | 13))
        {
            return self.fail(18);
        }
        self.comment = comment;
        true
    }
    pub fn file_comment(&self, i: u64, flags: u32) -> Vec<u8> {
        self.entry(i, flags)
            .map(|e| decode(&e.comment, flags, e.utf8))
            .unwrap_or_default()
    }
    pub fn set_file_comment(&mut self, i: u64, comment: Vec<u8>) -> bool {
        if self.entry(i, 0).is_some_and(|e| e.comment == comment) {
            return true;
        }
        let Some(e) = self.edit(i) else { return false };
        e.comment = comment;
        true
    }
    pub fn flag(&self, flag: u32, flags: u32) -> bool {
        let f = if flags & ZIP_FL_UNCHANGED != 0 {
            self.original_flags
        } else {
            self.flags
        };
        f & flag != 0
    }
    pub fn set_flag(&mut self, flag: u32, value: i32) -> bool {
        if flag == TORRENT {
            return self.fail(18);
        }
        let next = if value != 0 {
            self.flags | flag
        } else {
            self.flags & !flag
        };
        if next == self.flags {
            return true;
        }
        if flag != READONLY && !self.writable() {
            return false;
        }
        if flag == READONLY && value == 0 && self.original_flags & READONLY != 0 {
            return self.fail(25);
        }
        if flag == READONLY && value != 0 && self.changed() {
            return self.fail(15);
        }
        self.flags = next;
        true
    }
    pub fn attributes(&self, i: u64, flags: u32) -> Option<(u8, u32)> {
        let e = self.entry(i, flags)?;
        Some((e.opsys, e.attributes))
    }
    pub fn set_attributes(&mut self, i: u64, _flags: u32, opsys: u8, attr: u32) -> bool {
        let original = self
            .slots
            .get(i as usize)
            .and_then(|slot| slot.original.as_ref())
            .map(|entry| (entry.opsys, entry.attributes));
        let Some(e) = self.edit(i) else { return false };
        e.opsys = opsys;
        e.attributes = attr;
        e.attributes_set = original != Some((opsys, attr));
        true
    }
    pub fn set_mtime(&mut self, i: u64, mtime: i64, _flags: u32) -> bool {
        // The traditional encryption header can use the original DOS
        // modification time for the password check.
        if self
            .entry(i, 0)
            .is_some_and(|e| e.encryption == 1 && e.flags & 8 != 0)
        {
            return self.fail(28);
        }
        let Some(e) = self.edit(i) else { return false };
        e.dos_time = None;
        e.mtime = mtime;
        true
    }
    pub fn set_compression(&mut self, i: u64, method: i32, level: u32) -> bool {
        let unsupported = (!super::compression_supported(method)).then_some(16);
        let Some(e) = self.edit_codec(i, unsupported) else {
            return false;
        };
        e.method = method;
        e.compression_set = true;
        e.level = level;
        e.recode = true;
        true
    }
    pub fn set_encryption(&mut self, i: u64, method: u16, password: Option<Vec<u8>>) -> bool {
        let unsupported = (!super::encryption_supported(method)).then_some(24);
        let Some(e) = self.edit_codec(i, unsupported) else {
            return false;
        };
        e.encryption = method;
        e.encryption_set = true;
        e.password = password.map(|p| c_bytes(&p).to_vec());
        e.recode = true;
        true
    }
    pub fn delete(&mut self, i: u64) -> bool {
        if self.entry(i, 0).is_none() || !self.writable() {
            return false;
        }
        let slot = &mut self.slots[i as usize];
        slot.deleted = true;
        if let Some(e) = slot.current.take() {
            self.names.remove(&e.name(0));
        }
        true
    }
    pub fn rename(&mut self, i: u64, name: &[u8]) -> bool {
        let name = c_bytes(name);
        let Some(old) = self.entry(i, 0) else {
            return false;
        };
        if !self.writable() {
            return false;
        }
        if name.len() > 65535 || name.is_empty() || old.name.ends_with(b"/") != name.ends_with(b"/")
        {
            return self.fail(18);
        }
        if self.find(name, 0).is_some_and(|other| other as u64 != i) {
            return self.fail(10);
        }
        if old.name == name {
            return true;
        }
        let old_name = old.name(0);
        let Some(e) = self.edit(i) else { return false };
        e.name = name.to_vec();
        e.cp437 = false;
        e.utf8 = !name.is_ascii() && std::str::from_utf8(name).is_ok();
        let new_name = e.name(0);
        self.names.remove(&old_name);
        self.names.insert(new_name, i as usize);
        true
    }
    pub fn undo(&mut self, i: u64) -> bool {
        let Some(slot) = self.slots.get(i as usize) else {
            return self.fail(18);
        };
        if let Some(entry) = &slot.original
            && self
                .find(&entry.name(0), 0)
                .is_some_and(|other| other as u64 != i)
        {
            return self.fail(10);
        }
        if let Some(e) = &slot.current {
            let name = e.name(0);
            if self.names.get(&name) == Some(&(i as usize)) {
                self.names.remove(&name);
            }
        }
        if let Some(e) = &slot.original {
            self.names.insert(e.name(0), i as usize);
        }
        let slot = &mut self.slots[i as usize];
        slot.current.clone_from(&slot.original);
        slot.deleted = false;
        true
    }
    pub fn undo_archive(&mut self) -> bool {
        self.comment.clone_from(&self.original_comment);
        self.flags = self.original_flags;
        true
    }
    pub fn undo_all(&mut self) -> bool {
        self.names.clear();
        for (index, slot) in self.slots.iter_mut().enumerate() {
            slot.current.clone_from(&slot.original);
            slot.deleted = false;
            if let Some(e) = &slot.current {
                self.names.entry(e.name(0)).or_insert(index);
            }
        }
        self.undo_archive()
    }
    fn changed(&self) -> bool {
        self.comment != self.original_comment
            || self.slots.iter().any(Slot::dirty)
            || self.flags & WANT_TORRENT != 0
    }
    pub fn write(&self, mut progress: impl FnMut(f64) -> bool) -> Result<()> {
        if self.flags & READONLY != 0 {
            return Ok(());
        }
        let empty = self.slots.iter().all(|s| s.deleted);
        if empty && self.flags & KEEP_EMPTY == 0 {
            if (self.truncate || self.changed()) && self.path.exists() {
                fs::remove_file(&self.path).map_err(system(22))?;
            }
            return Ok(());
        }
        if !self.changed() && (!empty || self.path.exists()) {
            return Ok(());
        }
        let mut tmp = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o666))
            .tempfile_in(self.path.parent().unwrap_or_else(|| Path::new(".")))
            .map_err(system(12))?;
        if let Ok(metadata) = self.path.metadata() {
            tmp.as_file()
                .set_permissions(metadata.permissions())
                .map_err(system(6))?;
        }
        format::write(
            tmp.as_file_mut(),
            &self.slots,
            &self.comment,
            self.password.as_deref(),
            self.flags & WANT_TORRENT != 0,
            &mut progress,
        )?;
        tmp.persist(&self.path).map_err(|e| system(2)(e.error))?;
        // The final notification observes the published archive. The cancel
        // callback still runs, but the transaction can no longer be aborted.
        progress(1.0);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn encrypted_members_authenticate_before_reading() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("aes.zip");
        let mut state = State::open(&path, ZIP_CREATE).unwrap();
        for len in [19, 20] {
            let bytes = vec![b'a'; len];
            let index = state.add_bytes(len.to_string().as_bytes(), bytes, false, 0) as u64;
            assert!(state.set_compression(index, 0, 0));
            assert!(state.set_encryption(index, 259, Some(b"secret".to_vec())));
        }
        state.write(|_| true).unwrap();

        let mut archive = zip::ZipArchive::new(File::open(&path).unwrap()).unwrap();
        for (index, len) in [19, 20].into_iter().enumerate() {
            let mut file = archive.by_index_decrypt(index, b"secret").unwrap();
            let mut bytes = vec![];
            file.read_to_end(&mut bytes).unwrap();
            assert_eq!(bytes, vec![b'a'; len]);
            // AE-2 omits the CRC for payloads shorter than twenty bytes.
            assert_eq!(
                file.crc32(),
                if len < 20 { 0 } else { crc32fast::hash(&bytes) }
            );
        }
        let member = archive.by_index_raw(0).unwrap();
        let last = member.data_start().unwrap() + member.compressed_size() - 1;
        let mut bytes = fs::read(&path).unwrap();
        bytes[last as usize] ^= 1;
        fs::write(&path, bytes).unwrap();
        let mut state = State::open(&path, ZIP_RDONLY).unwrap();
        state.password = Some(b"secret".to_vec());
        assert!(state.reader(0, 0).is_none());
        assert_eq!(state.error.get().0, 7);
    }

    #[test]
    fn pending_lzma_prefixes_stop_at_complete_symbols_for_each_buffer_size() {
        // ZIP method 14 for "arbitrary" repeated 100 times.
        let packed = [
            0x09, 0x14, 0x05, 0x00, 0x5d, 0x00, 0x00, 0x04, 0x00, 0x00, 0x30, 0x9c, 0x88, 0x68,
            0x31, 0x8c, 0xc3, 0xb8, 0x36, 0xfd, 0x0a, 0xf8, 0x33, 0x6c, 0xe3, 0x71, 0x3b, 0x9e,
            0x7f, 0x23, 0xff, 0xff, 0xcd, 0x07, 0x00, 0x00,
        ];
        let original = b"arbitrary".repeat(100);
        let sizes = [
            1, 1, 2, 3, 4, 5, 6, 6, 8, 9, 9, 282, 282, 555, 555, 828, 900, 900, 900, 900, 900, 900,
            900,
        ];
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prefixes.zip");
        let mut state = State::open(&path, ZIP_CREATE).unwrap();
        state.add_bytes(b"data", original.clone(), false, 0);
        assert!(state.set_compression(0, 14, 0));
        state.write(|_| true).unwrap();
        let mut state = State::open(&path, 0).unwrap();
        for (i, size) in sizes.into_iter().enumerate() {
            let end = 14 + i;
            let entry = state.add_bytes(b"data", packed[..end].to_vec(), false, ZIP_FL_OVERWRITE);
            assert_eq!(entry, 0);
            assert!(state.set_compression(0, 14, 0));
            for chunk in [1, 7, 32, 273, 1024] {
                let mut reader = state.reader(0, 0).unwrap();
                let mut out = vec![];
                let mut buf = vec![0; chunk];
                loop {
                    let n = reader.read(&mut buf).unwrap();
                    if n == 0 {
                        break;
                    }
                    out.extend_from_slice(&buf[..n]);
                }
                assert_eq!(out.len(), size, "input {end}, chunk {chunk}");
                assert_eq!(out, original[..size]);
            }
        }
    }

    #[test]
    fn duplicate_names_keep_physical_indices() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("duplicates.zip");
        let mut state = State::open(&path, ZIP_CREATE).unwrap();
        state.add_bytes(b"one", b"first".to_vec(), false, 0);
        state.add_bytes(b"two", b"second".to_vec(), false, 0);
        state.write(|_| true).unwrap();
        let mut bytes = fs::read(&path).unwrap();
        for i in 0..bytes.len() - 2 {
            if &bytes[i..i + 3] == b"two" {
                bytes[i..i + 3].copy_from_slice(b"one");
            }
        }
        fs::write(&path, bytes).unwrap();
        let state = State::open(&path, 0).unwrap();
        assert_eq!(state.count(), 2);
        assert_eq!(state.locate(b"one", 0), 0);
        assert_eq!(
            state.reader(1, 0).unwrap().read_bytes(10).unwrap(),
            b"second"
        );
        assert_eq!(State::open(&path, ZIP_CHECKCONS).err(), Some((10, 0)));
    }
}
