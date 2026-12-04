//! DBA connections, including PHP's file locking and persistent connections.

mod driver;
#[cfg(target_os = "macos")]
mod ndbm;

use super::{BuiltinClass, arg, fs};
use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::vm::{Vm, ops};
use crate::zval::{ZStr, Zval};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::{fd::AsRawFd, unix::ffi::OsStrExt};
use std::path::Path;
use std::rc::{Rc, Weak};

const HANDLERS: &[(&str, &str)] = &[
    #[cfg(target_os = "macos")]
    ("ndbm", "NDBM"),
    (
        "cdb",
        "0.75, $Id: e694d6a6eb12f2bbad27f8ec7ebf3788257532d9 $",
    ),
    (
        "cdb_make",
        "0.75, $Id: 570e3625b0cea5c29455cecf40fdfd491c0eb3c6 $",
    ),
    (
        "inifile",
        "1.0, $Id: 4dc687ea6681ffc42006a5fa64ac97f828c52ce1 $",
    ),
    (
        "flatfile",
        "1.0, $Id: a68fed7e38c4318d938b19f5644d9962fe0beb49 $",
    ),
];

/// `PHP_MINFO(dba)` joins handler names with a trailing space.
pub(crate) fn handler_list() -> String {
    let mut out = String::new();
    for (name, _) in HANDLERS {
        out.push_str(name);
        out.push(' ');
    }
    out
}

pub(super) fn set_default_handler(vm: &mut Vm, value: &[u8]) -> bool {
    if value.is_empty() {
        return true;
    }
    if handler_name(value).is_some() {
        true
    } else {
        warn(
            vm,
            &format!("No such handler: {}", String::from_utf8_lossy(value)),
        );
        false
    }
}

fn handler_name(name: &[u8]) -> Option<&'static str> {
    HANDLERS.iter().find_map(|(handler, _)| {
        name.eq_ignore_ascii_case(handler.as_bytes())
            .then_some(*handler)
    })
}

type Shared = Rc<RefCell<Database>>;
type PersistentKey = (Vec<u8>, Vec<u8>, Vec<u8>);

thread_local! {
    static PERSISTENT: RefCell<HashMap<PersistentKey, Shared>> = RefCell::new(HashMap::new());
}

#[derive(Default)]
struct Registry(RefCell<Vec<RegistryEntry>>);
struct RegistryEntry {
    id: u32,
    database: Weak<RefCell<Database>>,
    persistent: Option<PersistentKey>,
}

struct Database {
    store: driver::Store,
    path: Vec<u8>,
    mode: u8,
    locking: Option<Lock>,
    keys: Vec<Vec<u8>>,
    position: usize,
    last_ini_fetch: Option<(Vec<u8>, usize)>,
    handler: &'static str,
}

impl Drop for Database {
    fn drop(&mut self) {
        self.store.finish();
    }
}

struct Lock {
    _file: File,
    exclusive: bool,
}

struct Connection {
    database: Option<Shared>,
    registry: Weak<Registry>,
    id: u32,
    persistent: Option<PersistentKey>,
}
crate::native_leaf!(
    Connection,
    Connection {
        database: _,
        registry: _,
        id: _,
        persistent: _
    }
);

impl Connection {
    fn close(&mut self, explicit: bool) {
        if let Some(registry) = self.registry.upgrade() {
            registry.0.borrow_mut().retain(|entry| entry.id != self.id);
        }
        let database = self.database.take();
        if explicit && let (Some(database), Some(key)) = (database, self.persistent.as_ref()) {
            PERSISTENT.with(|pool| {
                let mut pool = pool.borrow_mut();
                if pool.get(key).is_some_and(|pooled| {
                    Rc::ptr_eq(pooled, &database) && Rc::strong_count(&database) == 2
                }) {
                    pool.remove(key);
                }
            });
        }
    }
}
impl Drop for Connection {
    fn drop(&mut self) {
        self.close(false);
    }
}

fn registry(vm: &mut Vm) -> Rc<Registry> {
    let state = vm.extension_state(b"dba").expect("DBA request state");
    state
        .data::<Registry>()
        .expect("active DBA request")
        .unwrap_or_else(|| state.initialize(Registry::default()).unwrap())
}

fn connect_object(
    vm: &mut Vm,
    active: &Rc<Registry>,
    database: Shared,
    persistent: Option<PersistentKey>,
) -> Zval {
    let class = vm
        .find_class(b"Dba\\Connection")
        .expect("registered DBA class");
    let object = vm.instantiate_raw(&class);
    let id = object.handle();
    let _ = object.attach_native(Connection {
        id,
        registry: Rc::downgrade(active),
        database: Some(Rc::clone(&database)),
        persistent: persistent.clone(),
    });
    let mut entries = active.0.borrow_mut();
    entries.push(RegistryEntry {
        id,
        database: Rc::downgrade(&database),
        persistent,
    });
    Zval::Obj(object)
}

fn warn(vm: &mut Vm, message: &str) {
    vm.warn(format!("{}(): {message}", vm.current_function_name()));
}

fn notice(vm: &mut Vm, message: &str) {
    vm.notice(format!("{}(): {message}", vm.current_function_name()));
}

struct Mode {
    kind: u8,
    lock: Option<u8>,
    nonblocking: bool,
}

fn parse_mode(vm: &mut Vm, mode: &[u8]) -> Option<Mode> {
    let test = mode.get(1) == Some(&b't') || mode.len() == 3;
    let lock = match mode.get(1) {
        None => Some(b'd'),
        Some(b'l') => Some(b'l'),
        Some(b'd') => Some(b'd'),
        Some(b'-' | b't') => None,
        _ => None,
    };
    let error = match mode {
        [] => "must not be empty",
        _ if mode.len() > 3 => "must be at most 3 characters",
        [_, _, third] if *third != b't' => "third character must be \"t\"",
        [_, second, ..] if !matches!(second, b'd' | b'l' | b'-' | b't') => {
            "second character must be one of \"d\", \"l\", \"-\", or \"t\""
        }
        [first, ..] if !matches!(first, b'r' | b'w' | b'c' | b'n') => {
            "first character must be one of \"r\", \"w\", \"c\", or \"n\""
        }
        _ if mode.get(1) == Some(&b'-') && test => {
            "cannot combine mode \"-\" (no lock) and \"t\" (test lock)"
        }
        _ => {
            return Some(Mode {
                kind: mode[0],
                lock,
                nonblocking: test,
            });
        }
    };
    vm.arg_value_error(2, error);
    None
}

fn driver_failure(vm: &mut Vm, handler: &str, message: &str) -> Zval {
    let mut text = format!("Driver initialization failed for handler: {handler}");
    if !message.is_empty() {
        text.push_str(": ");
        text.push_str(message);
    }
    warn(vm, &text);
    Zval::Bool(false)
}

fn stream_failure(vm: &mut Vm, path: &[u8], error: io::Error) -> Zval {
    let text = error.to_string();
    let reason = text
        .rsplit_once(" (os error ")
        .map_or(text.as_str(), |(reason, _)| reason);
    vm.warn(format!(
        "{}({}): Failed to open stream: {reason}",
        vm.current_function_name(),
        String::from_utf8_lossy(path)
    ));
    Zval::Bool(false)
}

/// Paths that `php_stream_locate_url_wrapper` routes away from the plain-files
/// opener. `data:` needs no `://` (streams.c:2026); `file://` stays filesystem.
fn non_file_url(path: &[u8]) -> bool {
    let lower = path.to_ascii_lowercase();
    if lower.starts_with(b"data:") {
        return true;
    }
    matches!(super::streams::path_scheme(path), Some(scheme) if !scheme.eq_ignore_ascii_case(b"file"))
}

/// Lock-stream fopen mode for `php_dba_open`'s lock open (dba.c).
fn lock_stream_mode(kind: u8, db_lock: bool) -> &'static [u8] {
    match kind {
        b'r' => b"rb",
        b'w' => b"r+b",
        b'n' => b"w+b",
        b'c' if db_lock => b"a+b",
        b'c' => b"w+b",
        _ => b"r+b",
    }
}

fn open_impl(vm: &mut Vm, args: &mut CallArgs, persistent: bool) -> Zval {
    let path = vm.zval_to_bytes_silent(&arg(args, 0));
    let mode_bytes = vm.zval_to_bytes_silent(&arg(args, 1));
    let requested = match arg(args, 2) {
        Zval::Null | Zval::Undef => None,
        value => Some(vm.zval_to_bytes_silent(&value)),
    };
    if path.is_empty() || path.contains(&0) {
        vm.arg_value_error(
            1,
            if path.is_empty() {
                "must not be empty"
            } else {
                "must not contain any null bytes"
            },
        );
        return Zval::Null;
    }
    if mode_bytes.is_empty() {
        vm.arg_value_error(2, "must not be empty");
        return Zval::Null;
    }
    if requested.as_deref() == Some(b"") {
        vm.arg_value_error(3, "must not be empty");
        return Zval::Null;
    }
    for index in [4, 5] {
        if ops::to_long(&arg(args, index)) < 0 {
            vm.arg_value_error(index + 1, "must be greater than or equal to 0");
            return Zval::Null;
        }
    }

    let active = registry(vm);
    let persistent_key = persistent.then(|| {
        (
            path.clone(),
            mode_bytes.clone(),
            requested.clone().unwrap_or_default(),
        )
    });
    if let Some(database) = persistent_key
        .as_ref()
        .and_then(|key| PERSISTENT.with(|pool| pool.borrow().get(key).cloned()))
    {
        return connect_object(vm, &active, database, persistent_key);
    }

    let handler = if let Some(requested) = requested {
        let Some(handler) = handler_name(&requested) else {
            warn(
                vm,
                &format!(
                    "Handler \"{}\" is not available",
                    String::from_utf8_lossy(&requested)
                ),
            );
            return Zval::Bool(false);
        };
        handler
    } else {
        let default = vm
            .ini
            .get(b"dba.default_handler".as_slice())
            .map_or(b"flatfile".as_slice(), ZStr::as_bytes);
        let Some(handler) = handler_name(default) else {
            warn(vm, "No default handler selected");
            return Zval::Bool(false);
        };
        handler
    };

    let Some(mode) = parse_mode(vm, &mode_bytes) else {
        return Zval::Null;
    };
    if mode.nonblocking && mode.lock.is_none() {
        warn(
            vm,
            &format!(
                "Handler {handler} doesn't uses locking for this mode which makes modifier t (test lock) obsolete"
            ),
        );
        return Zval::Bool(false);
    }
    // URL wrappers (data:, php://, http://, ...) must not be abs_path'd into the
    // cwd the way plain files are; open_basedir is enforced inside stream open.
    let url = non_file_url(&path);
    let absolute = if url {
        path.clone()
    } else {
        fs::abs_path(vm, &path)
    };
    if !url && fs::check_open_basedir(vm, &absolute) {
        return Zval::Bool(false);
    }
    if !url && handler == "ndbm" {
        let mut database_file = absolute.clone();
        database_file.extend_from_slice(b".db");
        if fs::check_open_basedir(vm, &database_file) {
            return Zval::Bool(false);
        }
    }
    let data_path = Path::new(std::ffi::OsStr::from_bytes(&absolute));
    let permission = if args.len() > 3 {
        ops::to_long(&arg(args, 3)) as u32
    } else {
        0o644
    };

    let mut listed_path = path;
    let locking = if let Some(lock_style) = mode.lock {
        let exclusive = mode.kind != b'r';
        let db_lock = lock_style == b'd';
        let same_path = (!url)
            .then(|| std::fs::canonicalize(data_path).ok())
            .flatten();
        let conflicts = active
            .0
            .borrow()
            .iter()
            .filter_map(|entry| entry.database.upgrade())
            .any(|db| {
                let db = db.borrow();
                db.locking
                    .as_ref()
                    .is_some_and(|lock| lock.exclusive || exclusive)
                    && (db.path == listed_path
                        || db.path == absolute
                        || same_path
                            .as_ref()
                            .is_some_and(|path| db.path == path.as_os_str().as_bytes()))
            });
        if conflicts {
            return driver_failure(
                vm,
                handler,
                "Unable to establish lock (database file already open)",
            );
        }

        // php_dba_open locks through php_stream_open_wrapper. Pathless streams
        // (data:, php://temp, ...) open but leave opened_path NULL; db-lock then
        // fails with "Unable to determine path for locking". .lck-lock opens the
        // stream and rejects ones that do not support flock.
        if url {
            let mut lock_name = listed_path.clone();
            if !db_lock {
                lock_name.extend_from_slice(b".lck");
            }
            let fname = vm.current_function_name();
            let stream_mode = lock_stream_mode(mode.kind, db_lock);
            let writable = exclusive || !db_lock;
            match super::streams::open_wrapper_as(
                vm,
                &lock_name,
                stream_mode,
                true,
                writable,
                &fname,
                &None,
            ) {
                None => return Zval::Bool(false),
                Some(opened) => {
                    if db_lock {
                        // Built-in URL wrappers never set opened_path.
                        let _ = opened;
                        return driver_failure(vm, handler, "Unable to determine path for locking");
                    }
                    let supports = matches!(
                        opened.data,
                        crate::resource::StreamData::File(_)
                            | crate::resource::StreamData::Stdin
                            | crate::resource::StreamData::Stdout
                            | crate::resource::StreamData::Stderr
                    ) || opened.stream_type == "STDIO";
                    if !supports {
                        return driver_failure(vm, handler, "Stream does not support locking");
                    }
                    let crate::resource::StreamData::File(file) = opened.data else {
                        return driver_failure(vm, handler, "Stream does not support locking");
                    };
                    let flag = if exclusive {
                        libc::LOCK_EX
                    } else {
                        libc::LOCK_SH
                    } | if mode.nonblocking { libc::LOCK_NB } else { 0 };
                    if unsafe { libc::flock(file.as_raw_fd(), flag) } != 0 {
                        return driver_failure(vm, handler, "Unable to establish lock");
                    }
                    Some(Lock {
                        _file: file,
                        exclusive,
                    })
                }
            }
        } else {
            let mut lock_path = absolute.clone();
            let mut display = listed_path.clone();
            if lock_style == b'l' {
                lock_path.extend_from_slice(b".lck");
                display.extend_from_slice(b".lck");
                if fs::check_open_basedir(vm, &lock_path) {
                    return Zval::Bool(false);
                }
            }
            let lock_path = Path::new(std::ffi::OsStr::from_bytes(&lock_path));
            let mut flags = OpenOptions::new();
            flags
                .read(true)
                .write(exclusive || lock_style == b'l')
                .create(lock_style == b'l' || matches!(mode.kind, b'c' | b'n'));
            let file = if !exclusive && lock_style == b'l' {
                File::open(lock_path).or_else(|_| flags.open(lock_path))
            } else {
                flags.open(lock_path)
            };
            let file = match file {
                Ok(file) => file,
                Err(error) => return stream_failure(vm, &display, error),
            };
            let flag = if exclusive {
                libc::LOCK_EX
            } else {
                libc::LOCK_SH
            } | if mode.nonblocking { libc::LOCK_NB } else { 0 };
            // The open File keeps the advisory lock alive until the connection closes.
            if unsafe { libc::flock(file.as_raw_fd(), flag) } != 0 {
                return driver_failure(vm, handler, "Unable to establish lock");
            }
            if db_lock {
                listed_path = std::fs::canonicalize(data_path).map_or_else(
                    |_| absolute.clone(),
                    |path| path.into_os_string().into_encoded_bytes(),
                );
            }
            Some(Lock {
                _file: file,
                exclusive,
            })
        }
    } else {
        None
    };

    let store = match driver::Store::open(handler, data_path, mode.kind, permission) {
        Ok(store) => store,
        Err(error) if handler.starts_with("cdb") && error.kind() == io::ErrorKind::Unsupported => {
            return driver_failure(vm, handler, "Update operations are not supported");
        }
        Err(_) if handler == "ndbm" => return driver_failure(vm, handler, ""),
        Err(error) => return stream_failure(vm, &listed_path, error),
    };
    let database = Rc::new(RefCell::new(Database {
        store,
        path: listed_path,
        mode: mode.kind,
        locking,
        handler,
        keys: Vec::new(),
        position: 0,
        last_ini_fetch: None,
    }));
    if let Some(key) = &persistent_key {
        PERSISTENT.with(|pool| {
            pool.borrow_mut().insert(key.clone(), Rc::clone(&database));
        });
    }
    connect_object(vm, &active, database, persistent_key)
}

fn db(vm: &mut Vm, value: &Zval, parameter: usize) -> Option<Shared> {
    if let Zval::Obj(object) = value
        && object.ce().is_subclass_of_name(b"dba\\connection")
    {
        let connection = object
            .native::<Connection, _>(|state| state.database.clone())
            .flatten();
        if connection.is_none() {
            vm.plain_error("DBA connection has already been closed");
        }
        return connection;
    }
    vm.arg_type_error(
        parameter,
        &format!(
            "must be of type Dba\\Connection, {} given",
            value.value_name()
        ),
    );
    None
}

fn writable(vm: &mut Vm, mode: u8) -> bool {
    if mode != b'r' {
        true
    } else {
        warn(vm, "Cannot perform a modification on a readonly database");
        false
    }
}

fn key(vm: &mut Vm, value: &Zval) -> Option<Vec<u8>> {
    let Zval::Arr(array) = value else {
        return Some(vm.zval_to_bytes_silent(value));
    };
    if array.len() != 2 {
        vm.arg_error(
            "Error",
            1,
            "must have exactly two elements: \"key\" and \"name\"",
        );
        return None;
    }
    let mut values = array.iter();
    let (_, group) = values.next().unwrap();
    let group = vm.to_zstr(&group.deref())?;
    let (_, name) = values.next().unwrap();
    let name = vm.to_zstr(&name.deref())?;
    if group.is_empty() {
        return Some(name.as_bytes().to_vec());
    }
    let mut key = vec![b'['];
    key.extend(group.as_bytes().iter().copied().take_while(|&b| b != 0));
    key.push(b']');
    key.extend(name.as_bytes().iter().copied().take_while(|&b| b != 0));
    Some(key)
}

fn open(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    open_impl(vm, args, false)
}
fn popen(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    open_impl(vm, args, true)
}

fn close(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let value = arg(args, 0);
    if db(vm, &value, 1).is_some()
        && let Zval::Obj(object) = value
    {
        object.native::<Connection, _>(|connection| connection.close(true));
    }
    Zval::Null
}

fn exists(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(database) = db(vm, &arg(args, 1), 2) else {
        return Zval::Null;
    };
    let Some(key) = key(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    Zval::Bool(database.borrow().store.fetch(&key, 0).is_some())
}

fn fetch(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let second = arg(args, 1);
    let third = arg(args, 2);
    let (connection, index, mut skip) = if matches!(&third, Zval::Obj(object) if object.ce().is_subclass_of_name(b"dba\\connection"))
        && matches!(
            second,
            Zval::Long(_) | Zval::Str(_) | Zval::Double(_) | Zval::Bool(_)
        ) {
        vm.deprecated("Calling dba_fetch() with $dba at the 3rd parameter is deprecated");
        (third, 3, ops::to_long(&second))
    } else {
        if args.len() > 2
            && !matches!(
                third,
                Zval::Long(_) | Zval::Str(_) | Zval::Double(_) | Zval::Bool(_) | Zval::Null
            )
        {
            vm.arg_type_error(
                3,
                &format!("must be of type int, {} given", third.value_name()),
            );
            return Zval::Null;
        }
        (second, 2, ops::to_long(&third))
    };
    if i32::try_from(skip).is_err() {
        vm.arg_value_error(3, "must be between -2147483648 and 2147483647");
        return Zval::Null;
    }
    let Some(database) = db(vm, &connection, index) else {
        return Zval::Null;
    };
    let Some(key) = key(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    if skip != 0 {
        let kind = database.borrow().handler;
        let message = match kind {
            "cdb" if skip < 0 => Some(format!(
                "Handler {kind} accepts only skip values greater than or equal to zero, using skip=0"
            )),
            "inifile" if skip < -1 => Some(format!(
                "Handler {kind} accepts only skip value -1 and greater, using skip=0"
            )),
            "cdb" | "inifile" => None,
            _ => Some(format!(
                "Handler {kind} does not support optional skip parameter, the value will be ignored"
            )),
        };
        if let Some(message) = message {
            notice(vm, &message);
            skip = 0;
        }
    }
    let mut database = database.borrow_mut();
    if database.handler != "inifile" {
        return bytes_or_false(database.store.fetch(&key, skip.max(0) as usize));
    }
    let continuation = if skip == -1 {
        database
            .last_ini_fetch
            .as_ref()
            .filter(|(previous, _)| previous.eq_ignore_ascii_case(&key))
    } else {
        None
    };
    let index = continuation.map_or(skip.max(0) as usize, |(_, index)| index.saturating_add(1));
    let result = database.store.fetch(&key, index);
    database.last_ini_fetch = (result.is_some() || continuation.is_some()).then_some((key, index));
    bytes_or_false(result)
}

fn bytes_or_false(value: Option<Vec<u8>>) -> Zval {
    value.map_or(Zval::Bool(false), |bytes| Zval::str(ZStr::new(bytes)))
}

fn key_split(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let value = arg(args, 0);
    if matches!(value, Zval::Null | Zval::Bool(false)) {
        vm.deprecated("dba_key_split(): Passing false or null is deprecated since 8.4");
        return Zval::Bool(false);
    }
    let bytes = vm.zval_to_bytes_silent(&value);
    let (group, name) = driver::split_key(&bytes);
    Zval::arr(ZArray::from_list(vec![
        Zval::str(ZStr::from_slice(group)),
        Zval::str(ZStr::from_slice(name)),
    ]))
}

fn firstkey(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    iterate(vm, args, true)
}
fn nextkey(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    iterate(vm, args, false)
}
fn iterate(vm: &mut Vm, args: &mut CallArgs, reset: bool) -> Zval {
    let Some(database) = db(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let mut database = database.borrow_mut();
    if reset {
        database.keys = database.store.keys();
        database.position = 0;
    }
    let key = database.keys.get(database.position).cloned();
    if key.is_some() {
        database.position += 1;
    }
    bytes_or_false(key)
}

fn write(vm: &mut Vm, args: &mut CallArgs, insert: bool) -> Zval {
    let Some(database) = db(vm, &arg(args, 2), 3) else {
        return Zval::Null;
    };
    let mode = database.borrow().mode;
    if !writable(vm, mode) {
        return Zval::Bool(false);
    }
    let Some(key) = key(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    let value = vm.zval_to_bytes_silent(&arg(args, 1));
    let mut database = database.borrow_mut();
    database.last_ini_fetch = None;
    let written = database.store.write(&key, value, insert).unwrap_or(false);
    Zval::Bool(written)
}

fn delete(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(database) = db(vm, &arg(args, 1), 2) else {
        return Zval::Null;
    };
    let mode = database.borrow().mode;
    if !writable(vm, mode) {
        return Zval::Bool(false);
    }
    let Some(key) = key(vm, &arg(args, 0)) else {
        return Zval::Null;
    };
    let mut database = database.borrow_mut();
    database.last_ini_fetch = None;
    let deleted = database.store.delete(&key).unwrap_or(false);
    Zval::Bool(deleted)
}

fn sync(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(database) = db(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let success = database.borrow_mut().store.sync().is_ok();
    Zval::Bool(success)
}

fn optimize(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(database) = db(vm, &arg(args, 0), 1) else {
        return Zval::Null;
    };
    let mode = database.borrow().mode;
    if !writable(vm, mode) {
        return Zval::Bool(false);
    }
    let success = database.borrow_mut().store.optimize().unwrap_or(false);
    Zval::Bool(success)
}

fn handlers(_: &mut Vm, args: &mut CallArgs) -> Zval {
    if !ops::truthy(&arg(args, 0)) {
        return Zval::arr(ZArray::from_list(
            HANDLERS.iter().map(|(name, _)| Zval::from(*name)).collect(),
        ));
    }
    let mut handlers = ZArray::new();
    for (name, description) in HANDLERS {
        handlers.set(Key::from_bytes(name.as_bytes()), Zval::from(*description));
    }
    Zval::arr(handlers)
}

fn list(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    let active = registry(vm);
    let entries = active.0.borrow();
    let mut result = ZArray::new();
    for (index, entry) in entries.iter().enumerate() {
        if let Some(key) = &entry.persistent
            && entries[index + 1..]
                .iter()
                .any(|later| later.persistent.as_ref() == Some(key))
        {
            continue;
        }
        if let Some(database) = entry.database.upgrade() {
            result.set(
                Key::Int(entry.id as i64),
                Zval::str(ZStr::from_slice(&database.borrow().path)),
            );
        }
    }
    Zval::arr(result)
}

fn construct(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    vm.plain_error(
        "Cannot directly construct Dba\\Connection, use dba_open() or dba_popen() instead",
    );
    Zval::Null
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("dba", "dba_open" => open(
        php_param!(path: string),
        php_param!(mode: string),
        php_param!(handler: (null|string) = php_default!(null)),
        php_param!(permission: int = php_default!(420)),
        php_param!(map_size: int = php_default!(0)),
        php_param!(flags: (null|int) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Dba\x5cConnection"))] }]),
    php_function!("dba", "dba_popen" => popen(
        php_param!(path: string),
        php_param!(mode: string),
        php_param!(handler: (null|string) = php_default!(null)),
        php_param!(permission: int = php_default!(420)),
        php_param!(map_size: int = php_default!(0)),
        php_param!(flags: (null|int) = php_default!(null))
    ) -> [crate::types::TypeDecl { mask: 2, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Dba\x5cConnection"))] }]),
    php_function!("dba", "dba_close" => close(
        php_param!(dba: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Dba\x5cConnection"))] }])
    ) -> void),
    php_function!("dba", "dba_exists" => exists(
        php_param!(key: (string|array)),
        php_param!(dba: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Dba\x5cConnection"))] }])
    ) -> bool),
    php_function!("dba", "dba_fetch" => fetch(
        php_param!(key: (string|array)),
        php_param!(dba: none),
        php_param!(skip: none = php_default!(0))
    ) -> (false|string)),
    php_function!("dba", "dba_key_split" => key_split(php_param!(key: (null|false|string))) -> (false|array)),
    php_function!("dba", "dba_firstkey" => firstkey(
        php_param!(dba: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Dba\x5cConnection"))] }])
    ) -> (false|string)),
    php_function!("dba", "dba_nextkey" => nextkey(
        php_param!(dba: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Dba\x5cConnection"))] }])
    ) -> (false|string)),
    php_function!("dba", "dba_list" => list() -> array),
    php_function!("dba", "dba_delete" => delete(
        php_param!(key: (string|array)),
        php_param!(dba: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Dba\x5cConnection"))] }])
    ) -> bool),
    crate::builtins::signatures::Function {
        name: "dba_insert",
        module: "dba",
        handler: |vm, args| write(vm, args, true),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"key"),
                    ty: Some(crate::types::TypeDecl::simple(96)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"value"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dba"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"Dba\x5cConnection"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(3),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    crate::builtins::signatures::Function {
        name: "dba_replace",
        module: "dba",
        handler: |vm, args| write(vm, args, false),
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"key"),
                    ty: Some(crate::types::TypeDecl::simple(96)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"value"),
                    ty: Some(crate::types::TypeDecl::simple(32)),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
                crate::func::ParamInfo {
                    name: crate::zval::ZStr::from_slice(b"dba"),
                    ty: Some(crate::types::TypeDecl {
                        mask: 0,
                        classes: vec![crate::types::TypeClass::Name(
                            crate::zval::ZStr::from_slice(b"Dba\x5cConnection"),
                        )],
                    }),
                    by_ref: false,
                    variadic: false,
                    default: None,
                    default_text: None,
                    attrs: vec![],
                    promoted: 0,
                    prefer_ref: false,
                },
            ],
            return_type: Some(crate::types::TypeDecl::simple(6)),
            flags: 4096,
            required: Some(3),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("dba", "dba_sync" => sync(
        php_param!(dba: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Dba\x5cConnection"))] }])
    ) -> bool),
    php_function!("dba", "dba_optimize" => optimize(
        php_param!(dba: [crate::types::TypeDecl { mask: 0, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Dba\x5cConnection"))] }])
    ) -> bool),
    php_function!("dba", "dba_handlers" => handlers(php_param!(full_info: bool = php_default!(false))) -> array),
];
pub static CONNECTION: BuiltinClass =
    BuiltinClass::new("dba\\connection", &[("__construct", construct)]);
