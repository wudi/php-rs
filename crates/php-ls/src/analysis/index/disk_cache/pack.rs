//! An append-only cache file. Each batch starts with a table of keys and
//! lengths, so restoring the catalog only reads the tables.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use super::{HEADER_BYTES, MAX_ENTRY_BYTES};

pub(super) const BATCH_ENTRIES: usize = 128;
const MAX_PACK_BYTES: u64 = 256 * 1024 * 1024;
const FRAME_HEADER: usize = 8;
const TABLE_ENTRY: usize = 20;
const MAGIC: [u8; 8] = *b"PHPLS\x01\r\n";

pub(super) struct Pack {
    #[cfg(unix)]
    file: File,
    #[cfg(not(unix))]
    file: std::sync::Mutex<File>,
    catalog: HashMap<u128, Record>,
}

#[derive(Clone, Copy)]
struct Record {
    offset: u64,
    length: usize,
}

impl Pack {
    pub(super) fn has_snapshots(&self) -> bool {
        !self.catalog.is_empty()
    }

    pub(super) fn open(directory: &Path) -> Option<Self> {
        let mut file = File::open(directory.join("snapshots.pack")).ok()?;
        let catalog = read_catalog(&mut file).ok()?;
        Some(Self {
            #[cfg(unix)]
            file,
            #[cfg(not(unix))]
            file: std::sync::Mutex::new(file),
            catalog,
        })
    }

    pub(super) fn read(&self, key: u128) -> Option<Vec<u8>> {
        let record = self.catalog.get(&key)?;
        let mut bytes = vec![0; record.length];
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileExt;
            self.file.read_exact_at(&mut bytes, record.offset).ok()?;
        }
        #[cfg(not(unix))]
        {
            let mut file = self.file.lock().ok()?;
            file.seek(SeekFrom::Start(record.offset)).ok()?;
            file.read_exact(&mut bytes).ok()?;
        }
        Some(bytes)
    }
}

fn read_catalog(file: &mut File) -> io::Result<HashMap<u128, Record>> {
    let mut catalog = HashMap::new();
    visit_records(file, |key, record| {
        catalog.insert(key, record);
    })?;
    Ok(catalog)
}

fn visit_records(file: &mut File, mut visit: impl FnMut(u128, Record)) -> io::Result<u64> {
    let size = file.metadata()?.len().min(MAX_PACK_BYTES);
    let mut magic = [0; MAGIC.len()];
    if size < MAGIC.len() as u64 || file.read_exact(&mut magic).is_err() || magic != MAGIC {
        return Ok(0);
    }

    let mut offset = MAGIC.len() as u64;
    let mut table = [0; TABLE_ENTRY * BATCH_ENTRIES];
    while size - offset >= FRAME_HEADER as u64 {
        let mut header = [0; FRAME_HEADER];
        file.read_exact(&mut header)?;
        let count = u32::from_le_bytes(header[..4].try_into().unwrap()) as usize;
        let frame_size = u64::from(u32::from_le_bytes(header[4..].try_into().unwrap()));
        if !(1..=BATCH_ENTRIES).contains(&count)
            || frame_size < (FRAME_HEADER + count * TABLE_ENTRY) as u64
            || frame_size > size - offset
        {
            break;
        }

        let table = &mut table[..count * TABLE_ENTRY];
        file.read_exact(table)?;
        let payload_start = offset + (FRAME_HEADER + table.len()) as u64;
        let entries = table.as_chunks::<TABLE_ENTRY>().0.iter().map(|bytes| {
            let key = u128::from_le_bytes(bytes[..16].try_into().unwrap());
            let length = u32::from_le_bytes(bytes[16..].try_into().unwrap()) as usize;
            (key, length)
        });
        if entries
            .clone()
            .any(|(_, length)| !(HEADER_BYTES..=MAX_ENTRY_BYTES + HEADER_BYTES).contains(&length))
            || entries
                .clone()
                .map(|(_, length)| length as u64)
                .sum::<u64>()
                != offset + frame_size - payload_start
        {
            break;
        }

        let mut payload = payload_start;
        for (key, length) in entries {
            visit(
                key,
                Record {
                    offset: payload,
                    length,
                },
            );
            payload += length as u64;
        }
        offset += frame_size;
        file.seek(SeekFrom::Start(offset))?;
    }
    Ok(offset)
}

pub(super) struct PackWriter {
    path: PathBuf,
    file: BufWriter<File>,
    length: u64,
    _lock: File,
}

impl PackWriter {
    pub(super) fn open(directory: &Path) -> Option<Self> {
        fs::create_dir_all(directory).ok()?;
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join("snapshots.lock"))
            .ok()?;
        lock.try_lock().ok()?;
        let path = directory.join("snapshots.pack");
        let mut options = File::options();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&path).ok()?;
        let mut length = visit_records(&mut file, |_, _| {}).ok()?;
        if file.metadata().ok()?.len() != length {
            file.set_len(length).ok()?;
        }
        file.seek(SeekFrom::Start(length)).ok()?;
        if length == 0 {
            file.write_all(&MAGIC).ok()?;
            length = MAGIC.len() as u64;
        }
        Some(Self {
            path,
            file: BufWriter::with_capacity(128 * 1024, file),
            length,
            _lock: lock,
        })
    }

    pub(super) fn append(&mut self, snapshots: &[(u128, &[u8])]) -> io::Result<()> {
        self.append_with_limit(snapshots, MAX_PACK_BYTES)
    }

    fn append_with_limit(&mut self, snapshots: &[(u128, &[u8])], limit: u64) -> io::Result<()> {
        if snapshots.is_empty() {
            return Ok(());
        }
        let lengths = || snapshots.iter().map(|&(key, bytes)| (key, bytes.len()));
        let frame = frame_size(lengths());
        if MAGIC.len() as u64 + frame > limit {
            return Err(io::Error::other(
                "index cache batch exceeds pack size limit",
            ));
        }
        if self.length + frame > limit {
            return self.compact(snapshots, frame, limit);
        }
        write_frame_table(&mut self.file, lengths(), frame)?;
        for &(_, bytes) in snapshots {
            self.file.write_all(bytes)?;
        }
        self.file.flush()?;
        self.length += frame;
        Ok(())
    }

    fn compact(
        &mut self,
        incoming: &[(u128, &[u8])],
        incoming_size: u64,
        limit: u64,
    ) -> io::Result<()> {
        // Copy to a replacement inode, leaving readers' file offsets valid.
        let mut source = File::open(&self.path)?;
        let mut catalog = read_catalog(&mut source)?;
        for (key, _) in incoming {
            catalog.remove(key);
        }
        let mut records: Vec<_> = catalog.into_iter().collect();
        records.sort_unstable_by_key(|(_, record)| record.offset);

        let base_size = MAGIC.len() as u64 + incoming_size;
        let overhead = |count: usize| count.div_ceil(BATCH_ENTRIES) as u64 * FRAME_HEADER as u64;
        let mut retained_size = records
            .iter()
            .map(|(_, record)| TABLE_ENTRY as u64 + record.length as u64)
            .sum::<u64>();
        let mut keep_from = 0;
        if base_size + retained_size + overhead(records.len()) > limit {
            // Leave some room for edits when the live records exceed the cap.
            let target = (limit - limit / 8).max(base_size);
            while base_size + retained_size + overhead(records.len() - keep_from) > target {
                retained_size -= TABLE_ENTRY as u64 + records[keep_from].1.length as u64;
                keep_from += 1;
            }
        }
        let mut source = BufReader::with_capacity(128 * 1024, source);
        let mut replacement = BufWriter::with_capacity(
            128 * 1024,
            tempfile::NamedTempFile::new_in(self.path.parent().unwrap())?,
        );
        replacement.write_all(&MAGIC)?;
        let mut position = source.stream_position()?;
        for batch in records[keep_from..].chunks(BATCH_ENTRIES) {
            let lengths = || batch.iter().map(|&(key, record)| (key, record.length));
            write_frame_table(&mut replacement, lengths(), frame_size(lengths()))?;
            for &(_, record) in batch {
                let delta = record.offset as i64 - position as i64;
                source.seek_relative(delta)?;
                let count = io::copy(
                    &mut source.by_ref().take(record.length as u64),
                    &mut replacement,
                )?;
                if count != record.length as u64 {
                    return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
                }
                position = record.offset + count;
            }
        }
        write_frame_table(
            &mut replacement,
            incoming.iter().map(|&(key, bytes)| (key, bytes.len())),
            incoming_size,
        )?;
        for &(_, bytes) in incoming {
            replacement.write_all(bytes)?;
        }
        replacement.flush()?;
        let file = replacement
            .into_inner()
            .map_err(|error| error.into_error())?;
        self.file = BufWriter::with_capacity(128 * 1024, file.persist(&self.path)?);
        self.length = base_size + retained_size + overhead(records.len() - keep_from);
        Ok(())
    }
}

fn frame_size(lengths: impl ExactSizeIterator<Item = (u128, usize)>) -> u64 {
    (FRAME_HEADER + lengths.len() * TABLE_ENTRY) as u64
        + lengths.map(|(_, len)| len as u64).sum::<u64>()
}

fn write_frame_table(
    writer: &mut impl Write,
    lengths: impl ExactSizeIterator<Item = (u128, usize)>,
    frame: u64,
) -> io::Result<()> {
    let mut table = [0; FRAME_HEADER + BATCH_ENTRIES * TABLE_ENTRY];
    let count = lengths.len();
    table[..4].copy_from_slice(&(count as u32).to_le_bytes());
    table[4..8].copy_from_slice(&(frame as u32).to_le_bytes());
    for ((key, len), entry) in lengths.zip(table[FRAME_HEADER..].as_chunks_mut::<TABLE_ENTRY>().0) {
        entry[..16].copy_from_slice(&key.to_le_bytes());
        entry[16..].copy_from_slice(&(len as u32).to_le_bytes());
    }
    writer.write_all(&table[..FRAME_HEADER + count * TABLE_ENTRY])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_partial_batch_keeps_older_snapshots_and_is_repaired_before_append() {
        let storage = tempfile::tempdir().unwrap();
        let directory = storage.path();
        let first = [1; HEADER_BYTES + 2];
        let second = [2; HEADER_BYTES + 4];
        let third = [3; HEADER_BYTES + 8];

        let mut writer = PackWriter::open(directory).unwrap();
        writer.append(&[(1, &first), (2, &second)]).unwrap();
        assert!(PackWriter::open(directory).is_none());
        let available = Pack::open(directory).unwrap();
        assert_eq!(available.read(1).unwrap(), first);
        assert_eq!(available.read(2).unwrap(), second);
        let valid_length = writer.length;
        writer.append(&[(1, &third)]).unwrap();
        drop(writer);

        let file = File::options()
            .write(true)
            .open(directory.join("snapshots.pack"))
            .unwrap();
        file.set_len(valid_length + FRAME_HEADER as u64 + TABLE_ENTRY as u64 + 1)
            .unwrap();
        drop(file);
        let available = Pack::open(directory).unwrap();
        assert_eq!(available.read(1).unwrap(), first);
        assert_eq!(available.read(2).unwrap(), second);

        let mut writer = PackWriter::open(directory).unwrap();
        assert_eq!(writer.length, valid_length);
        writer.append(&[(1, &third)]).unwrap();
        let current = Pack::open(directory).unwrap();
        assert_eq!(current.read(1).unwrap(), third);
        assert_eq!(available.read(1).unwrap(), first);
        assert_eq!(current.read(2).unwrap(), second);

        let limit = writer.length;
        writer.append_with_limit(&[(2, &third)], limit).unwrap();
        let rotated = Pack::open(directory).unwrap();
        assert_eq!(rotated.read(1).unwrap(), third);
        assert_eq!(rotated.read(2).unwrap(), third);
        assert_eq!(current.read(1).unwrap(), third);
        assert_eq!(current.read(2).unwrap(), second);
    }

    #[test]
    fn an_overfull_pack_keeps_the_newest_records_and_respects_the_limit() {
        let storage = tempfile::tempdir().unwrap();
        let directory = storage.path();
        let first = [1; 40];
        let second = [2; 40];
        let third = [3; 40];
        let fourth = [4; 40];
        let limit = 250;
        let mut writer = PackWriter::open(directory).unwrap();
        writer
            .append_with_limit(&[(1, &first), (2, &second), (3, &third)], limit)
            .unwrap();
        writer
            .append_with_limit(&[(4, &third), (4, &fourth)], limit)
            .unwrap();

        let pack = Pack::open(directory).unwrap();
        assert!(pack.read(1).is_none());
        assert!(pack.read(2).is_none());
        assert_eq!(pack.read(3).unwrap(), third);
        assert_eq!(pack.read(4).unwrap(), fourth);
        let file = directory.join("snapshots.pack");
        assert_eq!(fs::metadata(&file).unwrap().len(), writer.length);
        assert!(writer.length <= limit);
        assert!(writer.append_with_limit(&[(5, &[0; 250])], limit).is_err());
        assert_eq!(fs::metadata(file).unwrap().len(), writer.length);
    }
}
