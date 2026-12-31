//! `MaxMind\Db\Reader` and `Metadata` bindings.

use std::fs::{self, File};
use std::io::Read;
use std::rc::Rc;
use std::sync::Arc;

use crate::args::Arguments;
use crate::array::{ArrayHandle, Key, ZArray};
use crate::builtins::classes::DirectMethod;
use crate::builtins::ext_kit::{self, array_arg, str_arg, with_this};
use crate::builtins::fs as fs_api;
use crate::class::ClassEntry;
use crate::object::{Extra, NativeData, ZObj};
use crate::vm::Vm;
use crate::zval::{ZStr, Zval, prefix_nul};

use super::cache::{DbCache, FileId};
use super::db::{Database, MAX_FILE_SIZE};
use super::decode::{Builder, Scalar};
use super::error::{Error, Result};
use super::ip;

const METADATA_CLASS: &[u8] = b"MaxMind\\Db\\Reader\\Metadata";
/// Slots in the per-reader cache of decoded records.
const RECORD_SLOTS: usize = 64;
/// Larger records are decoded on every lookup to bound retained memory.
const MAX_CACHED_RECORD: usize = 32 << 10;
const MAX_PREALLOC: usize = 1024;

#[derive(Default)]
struct ReaderData {
    db: Option<Arc<Database>>,
    records: Vec<Option<(u32, Zval)>>,
}

impl NativeData for ReaderData {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        for (_, value) in self.records.iter().flatten() {
            visit(value);
        }
    }
}

enum Failure {
    InvalidIp,
    Lookup(Error),
    Decode(Error),
}

impl ReaderData {
    /// Look up `ip`. `None` when the reader is closed.
    fn lookup(&mut self, ip: &[u8]) -> Option<std::result::Result<(Zval, u16), Failure>> {
        let db = self.db.as_deref()?;
        Some(lookup_in(db, &mut self.records, ip))
    }
}

fn lookup_in(
    db: &Database,
    records: &mut Vec<Option<(u32, Zval)>>,
    ip: &[u8],
) -> std::result::Result<(Zval, u16), Failure> {
    let addr = ip::parse(ip).ok_or(Failure::InvalidIp)?;
    let hit = db.lookup(addr).map_err(Failure::Lookup)?;
    let Some(offset) = hit.offset else {
        return Ok((Zval::Null, hit.prefix_len));
    };
    let slot = (offset.wrapping_mul(0x9e37_79b9) >> 26) as usize % RECORD_SLOTS;
    if let Some(Some((cached, value))) = records.get(slot)
        && *cached == offset
    {
        return Ok((value.clone(), hit.prefix_len));
    }
    let mut builder = PhpBuilder::default();
    let value = db
        .decode_data(offset, &mut builder)
        .map_err(Failure::Decode)?;
    if builder.size <= MAX_CACHED_RECORD {
        if records.is_empty() {
            records.resize(RECORD_SLOTS, None);
        }
        records[slot] = Some((offset, value.clone()));
    }
    Ok((value, hit.prefix_len))
}

pub(super) fn create_reader(_vm: &mut Vm, _ce: &Rc<ClassEntry>) -> Extra {
    ext_kit::payload(ReaderData::default())
}

#[derive(Default)]
struct PhpBuilder {
    /// Rough size of the decoded record.
    size: usize,
}

impl Builder for PhpBuilder {
    type Value = Zval;
    type Container = ZArray;

    fn scalar(&mut self, scalar: Scalar<'_>) -> Result<Zval> {
        self.size += 48;
        Ok(match scalar {
            Scalar::Utf8(s) | Scalar::Bytes(s) => {
                self.size += s.len();
                Zval::str(s)
            }
            Scalar::Double(v) => Zval::Double(v),
            Scalar::Float(v) => Zval::Double(v.into()),
            Scalar::Uint16(v) => Zval::Long(v.into()),
            Scalar::Uint32(v) => Zval::Long(v.into()),
            Scalar::Int32(v) => Zval::Long(v.into()),
            Scalar::Uint64(v) => i64::try_from(v).map_or_else(|_| v.to_string().into(), Zval::Long),
            Scalar::Uint128(v) => format!("0x{v:032X}").into(),
            Scalar::Bool(v) => Zval::Bool(v),
            Scalar::Unknown(kind) => return Err(Error::UnsupportedType(kind)),
        })
    }

    fn container(&mut self, len: usize, is_map: bool) -> ZArray {
        self.size += 96;
        if is_map {
            ZArray::new()
        } else {
            ZArray::with_capacity(len.min(MAX_PREALLOC))
        }
    }

    fn push(&mut self, array: &mut ZArray, value: Zval) {
        array.push(value);
    }

    fn insert(&mut self, map: &mut ZArray, key: &[u8], value: Zval) {
        self.size += key.len();
        // `add_assoc_zval` stops at the first NUL.
        map.set(Key::from_bytes(prefix_nul(key)), value);
    }

    fn finish(&mut self, container: ZArray) -> Zval {
        Zval::arr(container)
    }
}

fn text(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(bytes)
}

fn throw_invalid_db(vm: &mut Vm, msg: impl AsRef<str>) -> Zval {
    ext_kit::throw(vm, "MaxMind\\Db\\Reader\\InvalidDatabaseException", msg)
}

fn throw_decode(vm: &mut Vm, context: impl std::fmt::Display, error: Error) -> Zval {
    match error {
        Error::UnsupportedType(kind) => {
            throw_invalid_db(vm, format!("Invalid data type arguments: {kind}"))
        }
        _ => throw_invalid_db(vm, format!("{context}. {}", error.strerror())),
    }
}

fn throw_closed(vm: &mut Vm) -> Zval {
    ext_kit::throw(
        vm,
        "BadMethodCallException",
        "Attempt to read from a closed MaxMind DB.",
    )
}

enum OpenFail {
    Unreadable,
    Invalid,
}

fn open_database(vm: &mut Vm, given: &[u8]) -> std::result::Result<Arc<Database>, OpenFail> {
    if fs_api::check_open_basedir(vm, given) {
        return Err(OpenFail::Unreadable);
    }
    let abs = fs_api::abs_path(vm, given);
    if vm.sandbox.is_some() && !crate::sandbox::check_fs(vm, &abs, false) {
        return Err(OpenFail::Unreadable);
    }
    // The image lives outside the request heap, like a mapped file.
    let _persistent = crate::mem::pause();
    let os = fs_api::os_path(&abs);
    let meta = fs::metadata(os).map_err(|_| OpenFail::Unreadable)?;
    if !meta.is_file() {
        // Opening a FIFO could block.
        return Err(OpenFail::Invalid);
    }
    // Open even on a cache hit so permissions are enforced.
    let file = File::open(os).map_err(|_| OpenFail::Unreadable)?;
    let meta = file.metadata().map_err(|_| OpenFail::Invalid)?;
    if !meta.is_file() || meta.len() > MAX_FILE_SIZE {
        return Err(OpenFail::Invalid);
    }
    let cache = vm
        .extension_registry()
        .process_state::<DbCache>(b"maxminddb")
        .ok()
        .flatten();
    let id = FileId::new(abs, &meta);
    if let (Some(cache), Some(id)) = (&cache, &id)
        && let Some(db) = cache.with(|c| c.get(id))
    {
        return Ok(db);
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize + 1);
    file.take(MAX_FILE_SIZE + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| OpenFail::Invalid)?;
    if bytes.len() as u64 > MAX_FILE_SIZE {
        return Err(OpenFail::Invalid);
    }
    let db = Arc::new(Database::open(bytes).map_err(|_| OpenFail::Invalid)?);
    if let (Some(cache), Some(id)) = (cache, id) {
        cache.with(|c| c.insert(id, Arc::clone(&db)));
    }
    Ok(db)
}

pub(super) fn reader_construct(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let path = str_arg(args, 0);
    let given = prefix_nul(&path);
    match open_database(vm, given) {
        Ok(db) => {
            with_this(vm, |d: &mut ReaderData| {
                d.db = Some(db);
                d.records.clear();
            });
            Zval::Null
        }
        Err(OpenFail::Unreadable) => ext_kit::throw(
            vm,
            "InvalidArgumentException",
            format!(
                "The file \"{}\" does not exist or is not readable.",
                text(given)
            ),
        ),
        Err(OpenFail::Invalid) => throw_invalid_db(
            vm,
            format!(
                "Error opening database file ({}). Is this a valid MaxMind DB file?",
                text(given)
            ),
        ),
    }
}

pub(super) fn reader_close(vm: &mut Vm, _args: &mut Arguments) -> Zval {
    let closed = with_this(vm, |d: &mut ReaderData| std::mem::take(d).db.is_some());
    if closed != Some(true) {
        ext_kit::throw(
            vm,
            "BadMethodCallException",
            "Attempt to close a closed MaxMind DB.",
        );
    }
    Zval::Null
}

fn lookup_record(vm: &mut Vm, args: &Arguments) -> Option<(Zval, u16)> {
    let ip = str_arg(args, 0);
    let ip = prefix_nul(&ip);
    let Some(result) = with_this(vm, |d: &mut ReaderData| d.lookup(ip)).flatten() else {
        throw_closed(vm);
        return None;
    };
    let ip = text(ip);
    match result {
        Ok(found) => return Some(found),
        Err(Failure::InvalidIp) => ext_kit::throw(
            vm,
            "InvalidArgumentException",
            format!("The value \"{ip}\" is not a valid IP address."),
        ),
        Err(Failure::Lookup(error)) => {
            let msg = format!("Error looking up {ip}. {}", error.strerror());
            if error == Error::Ipv6LookupInIpv4Database {
                ext_kit::throw(vm, "InvalidArgumentException", msg)
            } else {
                throw_invalid_db(vm, msg)
            }
        }
        Err(Failure::Decode(error)) => throw_decode(
            vm,
            format_args!("Error while looking up data for {ip}"),
            error,
        ),
    };
    None
}

fn with_prefix((value, prefix): (Zval, u16)) -> Zval {
    let mut pair = ZArray::with_capacity(2);
    pair.push(value);
    pair.push(Zval::Long(prefix.into()));
    Zval::arr(pair)
}

pub(super) fn reader_get(vm: &mut Vm, args: &mut Arguments) -> Zval {
    lookup_record(vm, args).map_or(Zval::Null, |(value, _)| value)
}

pub(super) fn reader_get_with_prefix_len(vm: &mut Vm, args: &mut Arguments) -> Zval {
    lookup_record(vm, args).map_or(Zval::Null, with_prefix)
}

fn direct_lookup(this: &ZObj, args: &[&Zval]) -> Option<(Zval, u16)> {
    let [Zval::Str(ip)] = args else {
        return None;
    };
    this.native(|d: &mut ReaderData| d.lookup(prefix_nul(ip))?.ok())
        .flatten()
}

pub(super) const DIRECT: &[DirectMethod] = &[
    DirectMethod {
        name: b"get",
        call: |this, args| direct_lookup(this, args).map(|(value, _)| value),
    },
    DirectMethod {
        name: b"getWithPrefixLen",
        call: |this, args| direct_lookup(this, args).map(with_prefix),
    },
];

const METADATA_FIELDS: [(&[u8], &[u8]); 9] = [
    (b"binary_format_major_version", b"binaryFormatMajorVersion"),
    (b"binary_format_minor_version", b"binaryFormatMinorVersion"),
    (b"build_epoch", b"buildEpoch"),
    (b"database_type", b"databaseType"),
    (b"description", b"description"),
    (b"ip_version", b"ipVersion"),
    (b"languages", b"languages"),
    (b"record_size", b"recordSize"),
    (b"node_count", b"nodeCount"),
];

/// Assign one metadata property. Fresh objects take the direct slot write;
/// anything else goes through the engine so subclass rules apply.
fn set_property(vm: &mut Vm, object: &ZObj, name: &[u8], value: Zval, fresh: bool) {
    if fresh && let Some(info) = object.ce().props.get(name) {
        object.props.borrow_mut()[info.slot as usize] = value;
        return;
    }
    let scope = vm.find_class(METADATA_CLASS);
    vm.write_property_scoped(
        object,
        &ZStr::from_slice(name),
        value,
        scope.as_ref(),
        false,
    );
}

fn fill_metadata(vm: &mut Vm, object: &ZObj, metadata: &ArrayHandle, fresh: bool) {
    let mut set = |name: &[u8], value: Zval| set_property(vm, object, name, value, fresh);
    let (mut record_size, mut node_count) = (0i64, 0i64);
    for (key, name) in METADATA_FIELDS {
        let Some(value) = metadata.get_str(key) else {
            continue;
        };
        if let Zval::Long(n) = &*value {
            match key {
                b"record_size" => record_size = *n,
                b"node_count" => node_count = *n,
                _ => {}
            }
        }
        set(name, value.deref());
    }
    if record_size != 0 {
        set(b"nodeByteSize", Zval::Long(record_size / 4));
        set(
            b"searchTreeSize",
            Zval::Long(record_size.wrapping_mul(node_count) / 4),
        );
    }
}

pub(super) fn metadata_construct(vm: &mut Vm, args: &mut Arguments) -> Zval {
    if let (Some(this), Some(array)) = (vm.this(), array_arg(args, 0)) {
        fill_metadata(vm, &this, &array, false);
    }
    Zval::Null
}

pub(super) fn reader_metadata(vm: &mut Vm, _args: &mut Arguments) -> Zval {
    let decoded = with_this(vm, |d: &mut ReaderData| {
        Some(d.db.as_ref()?.decode_metadata(&mut PhpBuilder::default()))
    });
    let metadata = match decoded.flatten() {
        None => return throw_closed(vm),
        Some(Err(error)) => return throw_decode(vm, "Error while decoding metadata", error),
        Some(Ok(metadata)) => metadata,
    };
    let Some(ce) = vm.find_class(METADATA_CLASS) else {
        return Zval::Null;
    };
    let object = vm.instantiate_raw(&ce);
    if let Zval::Arr(array) = &metadata {
        fill_metadata(vm, &object, array, true);
    }
    Zval::Obj(object)
}
