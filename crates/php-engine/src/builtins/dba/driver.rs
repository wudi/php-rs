//! On-disk DBA backends. PHP's flatfile, inifile and CDB formats can be opened
//! and modified by either interpreter across separate processes.
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

pub(super) enum Store {
    Files(FileStore),
    #[cfg(target_os = "macos")]
    Ndbm(super::ndbm::Database),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Format {
    Flat,
    Ini,
    Cdb,
    CdbWriter,
}

pub(super) struct FileStore {
    file: File,
    format: Format,
    records: Vec<(Vec<u8>, Vec<u8>)>,
}

impl Store {
    pub(super) fn open(handler: &str, path: &Path, mode: u8, _permission: u32) -> io::Result<Self> {
        #[cfg(target_os = "macos")]
        if handler == "ndbm" {
            return super::ndbm::Database::open(path, mode, _permission).map(Self::Ndbm);
        }
        let mut flags = OpenOptions::new();
        flags
            .read(true)
            .write(mode != b'r')
            .create(matches!(mode, b'c' | b'n'))
            .truncate(mode == b'n')
            .mode(0o666);
        let file = flags.open(path)?;
        let format = match (handler, mode) {
            ("flatfile", _) => Format::Flat,
            ("inifile", _) => Format::Ini,
            ("cdb" | "cdb_make", b'r') => Format::Cdb,
            ("cdb" | "cdb_make", b'n') => Format::CdbWriter,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Unsupported database mode",
                ));
            }
        };
        Ok(Self::Files(FileStore {
            file,
            format,
            records: Vec::new(),
        }))
    }

    pub(super) fn fetch(&self, key: &[u8], skip: usize) -> Option<Vec<u8>> {
        match self {
            #[cfg(target_os = "macos")]
            Self::Ndbm(database) => database.fetch(key),
            Self::Files(store) => {
                let bytes = store.read().ok()?;
                match store.format {
                    Format::Flat => flat_rows(&bytes)
                        .filter(|row| row.key == key && row.live())
                        .nth(skip)
                        .map(|row| row.value.to_vec()),
                    Format::Ini => ini_rows(&bytes)
                        .filter(|row| row.matches(key))
                        .map(|row| row.value.unwrap_or_default())
                        .nth(skip)
                        .map(<[u8]>::to_vec),
                    Format::Cdb => cdb_find(&bytes, key, skip).map(<[u8]>::to_vec),
                    Format::CdbWriter => None,
                }
            }
        }
    }

    pub(super) fn keys(&self) -> Vec<Vec<u8>> {
        match self {
            #[cfg(target_os = "macos")]
            Self::Ndbm(database) => database.keys(),
            Self::Files(store) => {
                let Ok(bytes) = store.read() else {
                    return Vec::new();
                };
                match store.format {
                    Format::Flat => flat_rows(&bytes)
                        .filter(FlatRow::live)
                        .map(|row| row.key.to_vec())
                        .collect(),
                    Format::Ini => ini_rows(&bytes)
                        .map(|row| join_key(row.group, row.name))
                        .collect(),
                    Format::Cdb => cdb_rows(&bytes).map(|(key, _)| key.to_vec()).collect(),
                    Format::CdbWriter => Vec::new(),
                }
            }
        }
    }

    pub(super) fn write(&mut self, key: &[u8], value: Vec<u8>, insert: bool) -> io::Result<bool> {
        match self {
            #[cfg(target_os = "macos")]
            Self::Ndbm(database) => Ok(database.write(key, &value, insert)),
            Self::Files(store) => match store.format {
                Format::Flat => {
                    let mut bytes = store.read()?;
                    let existing = flat_rows(&bytes)
                        .find(|row| row.key == key && row.live())
                        .map(|row| row.key_start);
                    if let Some(start) = existing {
                        if insert {
                            return Ok(false);
                        }
                        bytes[start] = 0;
                    }
                    if key.is_empty() || key[0] == 0 {
                        return Ok(false);
                    }
                    writeln!(bytes, "{}", key.len())?;
                    bytes.extend_from_slice(key);
                    writeln!(bytes, "{}", value.len())?;
                    bytes.extend_from_slice(&value);
                    store.write(&bytes).map(|_| true)
                }
                Format::Ini => {
                    let bytes = store.read()?;
                    let (group, name) = split_key(c_string(key));
                    let mut bytes = if insert {
                        bytes
                    } else {
                        ini_delete(&bytes, group, name).0
                    };
                    ini_insert(&mut bytes, group, name, c_string(&value));
                    store.write(&bytes).map(|_| true)
                }
                Format::CdbWriter if insert => {
                    store.records.push((key.to_vec(), value));
                    Ok(true)
                }
                Format::Cdb | Format::CdbWriter => Ok(false),
            },
        }
    }

    pub(super) fn delete(&mut self, key: &[u8]) -> io::Result<bool> {
        match self {
            #[cfg(target_os = "macos")]
            Self::Ndbm(database) => Ok(database.delete(key)),
            Self::Files(store) => match store.format {
                Format::Flat => {
                    let mut bytes = store.read()?;
                    let Some(row) = flat_rows(&bytes).find(|row| row.key == key && row.live())
                    else {
                        return Ok(false);
                    };
                    let start = row.key_start;
                    bytes[start] = 0;
                    store.write(&bytes).map(|_| true)
                }
                Format::Ini => {
                    let (group, name) = split_key(c_string(key));
                    let (bytes, found) = ini_delete(&store.read()?, group, name);
                    if found {
                        store.write(&bytes)?;
                    }
                    Ok(found)
                }
                Format::Cdb | Format::CdbWriter => Ok(false),
            },
        }
    }

    pub(super) fn sync(&mut self) -> io::Result<()> {
        if let Self::Files(store) = self
            && matches!(store.format, Format::Flat | Format::Ini)
        {
            store.file.flush()?;
        }
        Ok(())
    }

    pub(super) fn optimize(&mut self) -> io::Result<bool> {
        self.sync().map(|()| true)
    }

    pub(super) fn finish(&mut self) {
        if let Self::Files(store) = self
            && store.format == Format::CdbWriter
            && let Ok(bytes) = emit_cdb(&store.records)
        {
            let _ = store.write(&bytes);
        }
    }
}

impl FileStore {
    fn read(&self) -> io::Result<Vec<u8>> {
        let mut file = &self.file;
        file.seek(SeekFrom::Start(0))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(data)?;
        self.file.set_len(data.len() as u64)?;
        self.file.flush()
    }
}

struct FlatRow<'a> {
    key_start: usize,
    key: &'a [u8],
    value: &'a [u8],
}
impl FlatRow<'_> {
    fn live(&self) -> bool {
        !self.key.is_empty() && self.key[0] != 0
    }
}

fn flat_rows(data: &[u8]) -> impl Iterator<Item = FlatRow<'_>> {
    let mut bytes = data;
    std::iter::from_fn(move || {
        let key_len = read_decimal(&mut bytes)?;
        let key_start = data.len() - bytes.len();
        let (key, rest) = bytes.split_at_checked(key_len)?;
        let mut rest = rest;
        let value_len = read_decimal(&mut rest)?;
        let (value, rest) = rest.split_at_checked(value_len)?;
        bytes = rest;
        Some(FlatRow {
            key_start,
            key,
            value,
        })
    })
}

fn read_decimal(bytes: &mut &[u8]) -> Option<usize> {
    let (line, rest) = bytes.split_at(bytes.iter().position(|&b| b == b'\n')?);
    let result = std::str::from_utf8(line).ok()?.trim().parse().ok()?;
    *bytes = rest.get(1..)?;
    Some(result)
}

fn c_string(bytes: &[u8]) -> &[u8] {
    bytes.split(|&b| b == 0).next().unwrap_or_default()
}

pub(super) fn split_key(bytes: &[u8]) -> (&[u8], &[u8]) {
    let Some(group) = bytes.strip_prefix(b"[") else {
        return (b"", bytes);
    };
    let Some(end) = c_string(group).iter().position(|&byte| byte == b']') else {
        return (b"", bytes);
    };
    (&group[..end], &group[end + 1..])
}

fn join_key(group: &[u8], name: &[u8]) -> Vec<u8> {
    if group.is_empty() {
        return name.to_vec();
    }
    [b"[".as_slice(), group, b"]", name].concat()
}

fn trim_ini(bytes: &[u8]) -> &[u8] {
    let trim = |byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r');
    let start = bytes.iter().position(|&b| !trim(b)).unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|&b| !trim(b))
        .map_or(start, |end| end + 1);
    &bytes[start..end]
}

struct IniRow<'a> {
    start: usize,
    end: usize,
    group: &'a [u8],
    name: &'a [u8],
    value: Option<&'a [u8]>,
}

impl IniRow<'_> {
    fn matches(&self, key: &[u8]) -> bool {
        let (group, name) = split_key(c_string(key));
        self.group.eq_ignore_ascii_case(group) && self.name.eq_ignore_ascii_case(name)
    }
}

fn ini_rows(bytes: &[u8]) -> impl Iterator<Item = IniRow<'_>> {
    let mut group: &[u8] = b"";
    let mut end = 0;
    bytes
        .split_inclusive(|&b| b == b'\n')
        .filter_map(move |raw| {
            let start = end;
            end += raw.len();
            let line = c_string(raw);
            if let Some(section) = line.strip_prefix(b"[") {
                let close = section.iter().position(|&b| b == b']')?;
                group = trim_ini(&section[..close]);
                return Some(IniRow {
                    start,
                    end,
                    group,
                    name: b"",
                    value: None,
                });
            }
            let separator = line.iter().position(|&b| b == b'=')?;
            Some(IniRow {
                start,
                end,
                group,
                name: trim_ini(&line[..separator]),
                value: Some(trim_ini(&line[separator + 1..])),
            })
        })
}

fn ini_delete(bytes: &[u8], group: &[u8], name: &[u8]) -> (Vec<u8>, bool) {
    let mut output = Vec::new();
    let mut last = 0;
    let mut found = false;
    let mut rows = ini_rows(bytes).peekable();
    while let Some(row) = rows.next() {
        if row.group.eq_ignore_ascii_case(group)
            && (name.is_empty() || row.name.eq_ignore_ascii_case(name))
        {
            output.extend_from_slice(&bytes[last..row.start]);
            last = row.end;
            if name.is_empty() {
                while rows.peek().is_some_and(|next| next.value.is_some()) {
                    rows.next();
                }
                last = rows.peek().map_or(bytes.len(), |next| next.start);
            }
            found = true;
        }
    }
    output.extend_from_slice(&bytes[last..]);
    (output, found)
}

fn ini_insert(bytes: &mut Vec<u8>, group: &[u8], name: &[u8], value: &[u8]) {
    let mut section = group.is_empty();
    let mut position = bytes.len();
    for row in ini_rows(bytes).filter(|row| row.value.is_none()) {
        if section {
            position = row.start;
            break;
        }
        section = row.group.eq_ignore_ascii_case(group);
    }
    let mut line = Vec::new();
    if position > 0 && bytes[position - 1] != b'\n' {
        line.push(b'\n');
    }
    if !section {
        line.extend(join_key(group, b""));
        line.push(b'\n');
    }
    if !name.is_empty() {
        line.extend_from_slice(name);
        line.push(b'=');
        line.extend_from_slice(value);
        line.push(b'\n');
    }
    bytes.splice(position..position, line);
}

const CDB_HEADER: usize = 2048;

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..)?.get(..4)?.try_into().ok()?,
    ))
}

fn cdb_record(bytes: &[u8]) -> Option<(&[u8], &[u8], &[u8])> {
    let key_len = read_u32(bytes, 0)? as usize;
    let value_len = read_u32(bytes, 4)? as usize;
    let (key, rest) = bytes.get(8..)?.split_at_checked(key_len)?;
    let (value, rest) = rest.split_at_checked(value_len)?;
    Some((key, value, rest))
}

fn cdb_rows(bytes: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut data = read_u32(bytes, 0)
        .and_then(|end| bytes.get(CDB_HEADER..end as usize))
        .unwrap_or_default();
    std::iter::from_fn(move || {
        let (key, value, rest) = cdb_record(data)?;
        data = rest;
        Some((key, value))
    })
}

fn cdb_hash(key: &[u8]) -> u32 {
    key.iter().fold(5381u32, |hash, &byte| {
        hash.wrapping_mul(33) ^ u32::from(byte)
    })
}

fn cdb_find<'a>(bytes: &'a [u8], key: &[u8], mut skip: usize) -> Option<&'a [u8]> {
    let hash = cdb_hash(key);
    let header = 8 * (hash as usize & 255);
    let table = read_u32(bytes, header)? as usize;
    let slots = read_u32(bytes, header + 4)? as usize;
    if slots == 0 {
        return None;
    }
    let start = (hash >> 8) as usize % slots;
    for index in 0..slots {
        let offset = table.checked_add(((start + index) % slots).checked_mul(8)?)?;
        let record = read_u32(bytes, offset.checked_add(4)?)? as usize;
        if record == 0 {
            return None;
        }
        if read_u32(bytes, offset)? == hash
            && let Some((stored, value, _)) = cdb_record(bytes.get(record..)?)
            && stored == key
        {
            if skip == 0 {
                return Some(value);
            }
            skip -= 1;
        }
    }
    None
}

fn emit_cdb(records: &[(Vec<u8>, Vec<u8>)]) -> io::Result<Vec<u8>> {
    let mut buckets: [Vec<(u32, u32)>; 256] = std::array::from_fn(|_| Vec::new());
    let mut bytes = vec![0; CDB_HEADER];
    let length = |n: usize| {
        u32::try_from(n).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "CDB file exceeds its format limit",
            )
        })
    };
    for (key, value) in records {
        let position = length(bytes.len())?;
        let hash = cdb_hash(key);
        buckets[hash as usize & 255].push((hash, position));
        bytes.extend_from_slice(&length(key.len())?.to_le_bytes());
        bytes.extend_from_slice(&length(value.len())?.to_le_bytes());
        bytes.extend_from_slice(key);
        bytes.extend_from_slice(value);
    }
    for (index, bucket) in buckets.iter().enumerate() {
        let start = bytes.len();
        let count = bucket.len() * 2;
        let header = index * 8;
        bytes[header..header + 4].copy_from_slice(&length(start)?.to_le_bytes());
        bytes[header + 4..header + 8].copy_from_slice(&length(count)?.to_le_bytes());
        let mut table = vec![(0, 0); count];
        for &(hash, position) in bucket {
            let mut slot = (hash >> 8) as usize % count;
            while table[slot].1 != 0 {
                slot = (slot + 1) % count;
            }
            table[slot] = (hash, position);
        }
        for (hash, position) in table {
            bytes.extend_from_slice(&hash.to_le_bytes());
            bytes.extend_from_slice(&position.to_le_bytes());
        }
    }
    length(bytes.len())?;
    Ok(bytes)
}
