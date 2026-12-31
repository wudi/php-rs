//! Pure-Rust PHP `ext-memcached` 3.3.0 implementation.
#![forbid(unsafe_code)]

mod client;
mod codec;
mod hash;
mod options;
mod protocol;
pub(crate) mod session;
mod transport;

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::args::Arguments;
use crate::array::{ArrayHandle, Key, ZArray};
use crate::builtins::BuiltinClass;
use crate::builtins::extensions::{Dependency, DependencyKind, ExtensionDefinition};
use crate::extension::{ClassDefinition, IniAccess, IniDefinition, ProcessContext, ProcessData};
use crate::vm::Vm;
use crate::zval::{ZRef, ZStr, Zval};

use client::{ClientState, DelayedItem, MemcachedHandle, PersistentPools};
use hash::VirtualBucketTable;
use options::*;
use protocol::StoreCmd;

const fn ini(
    name: &'static str,
    default: Option<&'static [u8]>,
    access: IniAccess,
) -> IniDefinition {
    IniDefinition {
        name,
        default,
        access,
        on_modify: None,
    }
}

const INI: &[IniDefinition] = &[
    ini("memcached.sess_locking", Some(b"1"), IniAccess::ALL),
    ini("memcached.sess_consistent_hash", Some(b"1"), IniAccess::ALL),
    ini(
        "memcached.sess_consistent_hash_type",
        Some(b"ketama"),
        IniAccess::ALL,
    ),
    ini("memcached.sess_binary_protocol", Some(b"1"), IniAccess::ALL),
    ini(
        "memcached.sess_number_of_replicas",
        Some(b"0"),
        IniAccess::ALL,
    ),
    ini(
        "memcached.sess_randomize_replica_read",
        Some(b"0"),
        IniAccess::ALL,
    ),
    ini(
        "memcached.sess_remove_failed_servers",
        Some(b"0"),
        IniAccess::ALL,
    ),
    ini("memcached.sess_connect_timeout", Some(b"0"), IniAccess::ALL),
    ini("memcached.sess_sasl_username", None, IniAccess::ALL),
    ini("memcached.sess_sasl_password", None, IniAccess::ALL),
    ini(
        "memcached.sess_prefix",
        Some(b"memc.sess.key."),
        IniAccess::ALL,
    ),
    ini("memcached.sess_persistent", Some(b"0"), IniAccess::ALL),
    ini(
        "memcached.sess_server_failure_limit",
        Some(b"0"),
        IniAccess::ALL,
    ),
    ini("memcached.sess_lock_wait_min", Some(b"150"), IniAccess::ALL),
    ini("memcached.sess_lock_wait_max", Some(b"150"), IniAccess::ALL),
    ini("memcached.sess_lock_retries", Some(b"5"), IniAccess::ALL),
    ini("memcached.sess_lock_expire", Some(b"0"), IniAccess::ALL),
    ini(
        "memcached.compression_type",
        Some(b"fastlz"),
        IniAccess::ALL,
    ),
    ini("memcached.compression_factor", Some(b"1.3"), IniAccess::ALL),
    ini(
        "memcached.compression_threshold",
        Some(b"2000"),
        IniAccess::ALL,
    ),
    ini("memcached.serializer", Some(b"php"), IniAccess::ALL),
    ini("memcached.store_retry_count", Some(b"2"), IniAccess::ALL),
    ini(
        "memcached.default_consistent_hash",
        Some(b"0"),
        IniAccess::ALL,
    ),
    ini(
        "memcached.default_binary_protocol",
        Some(b"0"),
        IniAccess::ALL,
    ),
    ini(
        "memcached.default_connect_timeout",
        Some(b"0"),
        IniAccess::ALL,
    ),
    ini("memcached.item_size_limit", Some(b"0"), IniAccess::ALL),
];

const MEMCACHED_CLASS_DECL: &str = r#"
class Memcached {
    public const int OPT_COMPRESSION = -1001;
    public const int OPT_COMPRESSION_TYPE = -1004;
    public const int OPT_PREFIX_KEY = -1002;
    public const int OPT_SERIALIZER = -1003;
    public const int OPT_USER_FLAGS = -1006;
    public const int OPT_STORE_RETRY_COUNT = -1005;

    public const bool HAVE_IGBINARY = true;
    public const bool HAVE_JSON = true;
    public const bool HAVE_MSGPACK = true;
    public const bool HAVE_SESSION = true;
    public const bool HAVE_SASL = true;

    public const int HASH_DEFAULT = 0;
    public const int HASH_MD5 = 1;
    public const int HASH_CRC = 2;
    public const int HASH_FNV1_64 = 3;
    public const int HASH_FNV1A_64 = 4;
    public const int HASH_FNV1_32 = 5;
    public const int HASH_FNV1A_32 = 6;
    public const int HASH_HSIEH = 7;
    public const int HASH_MURMUR = 8;

    public const int DISTRIBUTION_MODULA = 0;
    public const int DISTRIBUTION_CONSISTENT = 1;
    public const int DISTRIBUTION_VIRTUAL_BUCKET = 6;

    public const int OPT_HASH = 2;
    public const int OPT_DISTRIBUTION = 9;
    public const int OPT_LIBKETAMA_COMPATIBLE = 16;
    public const int OPT_LIBKETAMA_HASH = 17;
    public const int OPT_TCP_KEEPALIVE = 32;
    public const int OPT_BUFFER_WRITES = 10;
    public const int OPT_BINARY_PROTOCOL = 18;
    public const int OPT_NO_BLOCK = 0;
    public const int OPT_TCP_NODELAY = 1;
    public const int OPT_SOCKET_SEND_SIZE = 4;
    public const int OPT_SOCKET_RECV_SIZE = 5;
    public const int OPT_CONNECT_TIMEOUT = 14;
    public const int OPT_RETRY_TIMEOUT = 15;
    public const int OPT_DEAD_TIMEOUT = 36;
    public const int OPT_SEND_TIMEOUT = 19;
    public const int OPT_RECV_TIMEOUT = 20;
    public const int OPT_POLL_TIMEOUT = 8;
    public const int OPT_CACHE_LOOKUPS = 6;
    public const int OPT_SERVER_FAILURE_LIMIT = 21;
    public const int OPT_SERVER_TIMEOUT_LIMIT = 37;
    public const int OPT_AUTO_EJECT_HOSTS = 28;
    public const int OPT_HASH_WITH_PREFIX_KEY = 25;
    public const int OPT_NOREPLY = 26;
    public const int OPT_SORT_HOSTS = 12;
    public const int OPT_VERIFY_KEY = 13;
    public const int OPT_USE_UDP = 27;
    public const int OPT_NUMBER_OF_REPLICAS = 29;
    public const int OPT_RANDOMIZE_REPLICA_READ = 30;
    public const int OPT_REMOVE_FAILED_SERVERS = 35;

    public const int SERIALIZER_PHP = 1;
    public const int SERIALIZER_IGBINARY = 2;
    public const int SERIALIZER_JSON = 3;
    public const int SERIALIZER_JSON_ARRAY = 4;
    public const int SERIALIZER_MSGPACK = 5;

    public const int COMPRESSION_FASTLZ = 1;
    public const int COMPRESSION_ZLIB = 2;

    public const int GET_PRESERVE_ORDER = 1;
    public const int GET_EXTENDED = 2;
    public const bool GET_ERROR_RETURN_VALUE = false;

    public const int RES_SUCCESS = 0;
    public const int RES_FAILURE = 1;
    public const int RES_HOST_LOOKUP_FAILURE = 2;
    public const int RES_CONNECTION_FAILURE = 3;
    public const int RES_WRITE_FAILURE = 5;
    public const int RES_UNKNOWN_READ_FAILURE = 7;
    public const int RES_PROTOCOL_ERROR = 8;
    public const int RES_CLIENT_ERROR = 9;
    public const int RES_SERVER_ERROR = 10;
    public const int RES_CONNECTION_SOCKET_CREATE_FAILURE = 11;
    public const int RES_DATA_EXISTS = 12;
    public const int RES_NOTSTORED = 14;
    public const int RES_NOTFOUND = 16;
    public const int RES_PARTIAL_READ = 18;
    public const int RES_SOME_ERRORS = 19;
    public const int RES_NO_SERVERS = 20;
    public const int RES_END = 21;
    public const int RES_ERRNO = 26;
    public const int RES_TIMEOUT = 31;
    public const int RES_BUFFERED = 32;
    public const int RES_BAD_KEY_PROVIDED = 33;
    public const int RES_SERVER_MARKED_DEAD = 35;
    public const int RES_UNKNOWN_STAT_KEY = 36;
    public const int RES_E2BIG = 37;
    public const int RES_INVALID_ARGUMENTS = 38;
    public const int RES_AUTH_PROBLEM = 40;
    public const int RES_AUTH_FAILURE = 41;
    public const int RES_AUTH_CONTINUE = 42;
    public const int RES_SERVER_TEMPORARILY_DISABLED = 47;
    public const int RES_SERVER_MEMORY_ALLOCATION_FAILURE = 48;
    public const int RES_PAYLOAD_FAILURE = -1001;

    public function __construct(?string $persistent_id = null, ?callable $callback = null, ?string $connection_str = null) {}
    public function getResultCode(): int {}
    public function getResultMessage(): string {}
    public function getLastErrorCode(): int {}
    public function getLastErrorErrno(): int {}
    public function getLastErrorMessage(): string {}
    public function getLastDisconnectedServer(): array|false {}

    public function get(string $key, ?callable $cache_cb = null, int $get_flags = 0): mixed {}
    public function getByKey(string $server_key, string $key, ?callable $cache_cb = null, int $get_flags = 0): mixed {}
    public function getMulti(array $keys, int $get_flags = 0): array|false {}
    public function getMultiByKey(string $server_key, array $keys, int $get_flags = 0): array|false {}
    public function getDelayed(array $keys, bool $with_cas = false, ?callable $value_cb = null): bool {}
    public function getDelayedByKey(string $server_key, array $keys, bool $with_cas = false, ?callable $value_cb = null): bool {}
    public function fetch(): array|false {}
    public function fetchAll(): array|false {}

    public function set(string $key, mixed $value, int $expiration = 0): bool {}
    public function setByKey(string $server_key, string $key, mixed $value, int $expiration = 0): bool {}
    public function setMulti(array $items, int $expiration = 0): bool {}
    public function setMultiByKey(string $server_key, array $items, int $expiration = 0): bool {}
    public function add(string $key, mixed $value, int $expiration = 0): bool {}
    public function addByKey(string $server_key, string $key, mixed $value, int $expiration = 0): bool {}
    public function replace(string $key, mixed $value, int $expiration = 0): bool {}
    public function replaceByKey(string $server_key, string $key, mixed $value, int $expiration = 0): bool {}
    public function cas(string|int|float $cas_token, string $key, mixed $value, int $expiration = 0): bool {}
    public function casByKey(string|int|float $cas_token, string $server_key, string $key, mixed $value, int $expiration = 0): bool {}

    public function append(string $key, string $value): ?bool {}
    public function appendByKey(string $server_key, string $key, string $value): ?bool {}
    public function prepend(string $key, string $value): ?bool {}
    public function prependByKey(string $server_key, string $key, string $value): ?bool {}
    public function increment(string $key, int $offset = 1, int $initial_value = 0, int $expiry = 0): int|false {}
    public function incrementByKey(string $server_key, string $key, int $offset = 1, int $initial_value = 0, int $expiry = 0): int|false {}
    public function decrement(string $key, int $offset = 1, int $initial_value = 0, int $expiry = 0): int|false {}
    public function decrementByKey(string $server_key, string $key, int $offset = 1, int $initial_value = 0, int $expiry = 0): int|false {}
    public function touch(string $key, int $expiration = 0): bool {}
    public function touchByKey(string $server_key, string $key, int $expiration = 0): bool {}
    public function delete(string $key, int $time = 0): bool {}
    public function deleteByKey(string $server_key, string $key, int $time = 0): bool {}
    public function deleteMulti(array $keys, int $time = 0): array {}
    public function deleteMultiByKey(string $server_key, array $keys, int $time = 0): array {}
    public function flush(int $delay = 0): bool {}
    public function flushBuffers(): bool {}

    public function addServer(string $host, int $port, int $weight = 0): bool {}
    public function addServers(array $servers): bool {}
    public function getServerList(): array {}
    public function getServerByKey(string $server_key): array|false {}
    public function resetServerList(): bool {}
    public function quit(): bool {}
    public function getStats(?string $type = null): array|false {}
    public function getVersion(): array|false {}
    public function getAllKeys(): array|false {}
    public function setBucket(array $host_map, ?array $forward_map, int $replicas): bool {}

    public function getOption(int $option): mixed {}
    public function setOption(int $option, mixed $value): bool {}
    public function setOptions(array $options): bool {}
    public function setSaslAuthData(string $username, string $password): bool {}
    public function setEncodingKey(string $key): bool {}
    public function isPersistent(): bool {}
    public function isPristine(): bool {}
}
"#;

const CLASSES: &[ClassDefinition] = &[
    ClassDefinition {
        name: "MemcachedException",
        declaration: "class MemcachedException extends \\RuntimeException {}",
        handlers: &BuiltinClass::new("memcachedexception", &[]),
        clone: None,
    },
    ClassDefinition {
        name: "Memcached",
        declaration: MEMCACHED_CLASS_DECL,
        handlers: &BuiltinClass {
            no_clone: true,
            ..BuiltinClass::new(
                "memcached",
                &[
                    ("__construct", m_construct),
                    ("getresultcode", m_get_result_code),
                    ("getresultmessage", m_get_result_message),
                    ("getlasterrorcode", m_get_last_error_code),
                    ("getlasterrorerrno", m_get_last_error_errno),
                    ("getlasterrormessage", m_get_last_error_message),
                    ("getlastdisconnectedserver", m_get_last_disconnected_server),
                    ("get", m_get),
                    ("getbykey", m_get_by_key),
                    ("getmulti", m_get_multi),
                    ("getmultibykey", m_get_multi_by_key),
                    ("getdelayed", m_get_delayed),
                    ("getdelayedbykey", m_get_delayed_by_key),
                    ("fetch", m_fetch),
                    ("fetchall", m_fetch_all),
                    ("set", m_set),
                    ("setbykey", m_set_by_key),
                    ("setmulti", m_set_multi),
                    ("setmultibykey", m_set_multi_by_key),
                    ("add", m_add),
                    ("addbykey", m_add_by_key),
                    ("replace", m_replace),
                    ("replacebykey", m_replace_by_key),
                    ("cas", m_cas),
                    ("casbykey", m_cas_by_key),
                    ("append", m_append),
                    ("appendbykey", m_append_by_key),
                    ("prepend", m_prepend),
                    ("prependbykey", m_prepend_by_key),
                    ("increment", m_increment),
                    ("incrementbykey", m_increment_by_key),
                    ("decrement", m_decrement),
                    ("decrementbykey", m_decrement_by_key),
                    ("touch", m_touch),
                    ("touchbykey", m_touch_by_key),
                    ("delete", m_delete),
                    ("deletebykey", m_delete_by_key),
                    ("deletemulti", m_delete_multi),
                    ("deletemultibykey", m_delete_multi_by_key),
                    ("flush", m_flush),
                    ("flushbuffers", m_flush_buffers),
                    ("addserver", m_add_server),
                    ("addservers", m_add_servers),
                    ("getserverlist", m_get_server_list),
                    ("getserverbykey", m_get_server_by_key),
                    ("resetserverlist", m_reset_server_list),
                    ("quit", m_quit),
                    ("getstats", m_get_stats),
                    ("getversion", m_get_version),
                    ("getallkeys", m_get_all_keys),
                    ("setbucket", m_set_bucket),
                    ("getoption", m_get_option),
                    ("setoption", m_set_option),
                    ("setoptions", m_set_options),
                    ("setsaslauthdata", m_set_sasl_auth_data),
                    ("setencodingkey", m_set_encoding_key),
                    ("ispersistent", m_is_persistent),
                    ("ispristine", m_is_pristine),
                ],
            )
        },
        clone: None,
    },
];

fn init_process(_ctx: &ProcessContext<'_>) -> Result<ProcessData, String> {
    Ok(ProcessData::new(PersistentPools::new))
}

pub(super) const DEFINITION: ExtensionDefinition = ExtensionDefinition::new("memcached")
    .with_info(|_, m| {
        crate::builtins::ext_kit::info_rows(&[
            ("memcached support", "enabled"),
            ("Version", m.version()),
            ("libmemcached version", "pure-rust (1.0.18 compatible)"),
            ("SASL support", "yes"),
            ("Session support", "yes"),
            ("igbinary support", "yes"),
            ("json support", "yes"),
            ("msgpack support", "yes"),
        ])
    })
    .with_version(|| "3.3.0")
    .with_dependencies(&[
        Dependency {
            name: "json",
            kind: DependencyKind::Optional,
        },
        Dependency {
            name: "session",
            kind: DependencyKind::Optional,
        },
        Dependency {
            name: "spl",
            kind: DependencyKind::Optional,
        },
    ])
    .with_process_init(init_process)
    .with_ini(INI)
    .with_classes(CLASSES);

// ---------------------------------------------------------------------------
// INI & handle helpers
// ---------------------------------------------------------------------------

pub(super) fn ini_str(vm: &Vm, name: &[u8], default: &str) -> String {
    vm.ini
        .get(name)
        .map(|s| s.to_string_lossy())
        .unwrap_or_else(|| default.to_string())
}

pub(super) fn ini_long(vm: &Vm, name: &[u8], default: i64) -> i64 {
    vm.ini
        .get(name)
        .map_or(default, |v| super::errfuncs::parse_quantity(v.as_bytes()).0)
}

pub(super) fn ini_float(vm: &Vm, name: &[u8], default: f64) -> f64 {
    vm.ini
        .get(name)
        .and_then(|v| std::str::from_utf8(v.as_bytes()).ok())
        .and_then(|s| s.trim().parse::<f64>().ok())
        .unwrap_or(default)
}

pub(super) fn ini_bool(vm: &Vm, name: &[u8]) -> bool {
    vm.ini.get(name).is_some_and(|v| {
        super::errfuncs::ini_atoi(v.as_bytes()) as i32 != 0
            || [b"on".as_slice(), b"yes", b"true"]
                .iter()
                .any(|w| v.as_bytes().eq_ignore_ascii_case(w))
    })
}

fn default_options_from_ini(vm: &Vm) -> Options {
    let ct = ini_long(vm, b"memcached.default_connect_timeout", 0);
    let mut opts = Options {
        compression_type: CompressionType::from_ini(&ini_str(
            vm,
            b"memcached.compression_type",
            "fastlz",
        )),
        compression_factor: ini_float(vm, b"memcached.compression_factor", 1.3),
        compression_threshold: ini_long(vm, b"memcached.compression_threshold", 2000).max(0)
            as usize,
        serializer: Serializer::from_ini(&ini_str(vm, b"memcached.serializer", "php")),
        store_retry_count: ini_long(vm, b"memcached.store_retry_count", 2).max(0),
        binary_protocol: ini_bool(vm, b"memcached.default_binary_protocol"),
        item_size_limit: ini_long(vm, b"memcached.item_size_limit", 0).max(0) as usize,
        ..Default::default()
    };
    if ini_bool(vm, b"memcached.default_consistent_hash") {
        opts.apply_libketama_compatible(true);
    }
    if ct > 0 {
        opts.connect_timeout_ms = ct;
    }
    opts
}

fn zval_to_bool(v: &Zval) -> bool {
    match v.deref() {
        Zval::Undef | Zval::Null => false,
        Zval::Bool(b) => b,
        Zval::Long(n) => n != 0,
        Zval::Double(f) => f != 0.0,
        Zval::Str(s) => {
            let b = s.as_bytes();
            !b.is_empty() && b != b"0"
        }
        Zval::Arr(a) => !a.is_empty(),
        _ => true,
    }
}

fn zval_to_long(v: &Zval) -> i64 {
    crate::vm::ops::to_long(&v.deref())
}

fn zval_to_bytes(v: &Zval) -> Vec<u8> {
    match v.deref() {
        Zval::Str(s) => s.as_bytes().to_vec(),
        Zval::Long(n) => n.to_string().into_bytes(),
        Zval::Double(f) => f.to_string().into_bytes(),
        Zval::Bool(b) => {
            if b {
                b"1".to_vec()
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

fn with_handle<R>(vm: &mut Vm, f: impl FnOnce(&mut MemcachedHandle) -> R) -> Option<R> {
    let obj = vm.this_object()?;
    let result = obj.native::<MemcachedHandle, _>(f);
    if result.is_none() {
        vm.throw_error("MemcachedException", "Memcached constructor was not called");
    }
    result
}

fn get_state_arc(vm: &mut Vm) -> Option<Arc<Mutex<ClientState>>> {
    with_handle(vm, |h| Arc::clone(&h.state))
}

fn arg_bytes(args: &Arguments, idx: usize) -> Option<Vec<u8>> {
    match args.deref_value(idx)? {
        Zval::Str(s) => Some(s.as_bytes().to_vec()),
        Zval::Long(n) => Some(n.to_string().into_bytes()),
        Zval::Double(f) => Some(f.to_string().into_bytes()),
        Zval::Bool(b) => Some(if b { b"1".to_vec() } else { Vec::new() }),
        Zval::Null => None,
        _ => None,
    }
}

fn arg_long(args: &Arguments, idx: usize, default: i64) -> i64 {
    match args.deref_value(idx) {
        Some(Zval::Long(n)) => n,
        Some(Zval::Double(f)) => f as i64,
        Some(Zval::Bool(b)) => i64::from(b),
        Some(Zval::Str(s)) => std::str::from_utf8(s.as_bytes())
            .ok()
            .and_then(|t| t.trim().parse::<i64>().ok())
            .unwrap_or(default),
        _ => default,
    }
}

fn arg_bool(args: &Arguments, idx: usize, default: bool) -> bool {
    match args.deref_value(idx) {
        Some(v) => zval_to_bool(&v),
        None => default,
    }
}

fn parse_cas_token(val: &Zval) -> u64 {
    match val.deref() {
        Zval::Long(n) => n as u64,
        Zval::Double(f) => f as u64,
        Zval::Str(s) => std::str::from_utf8(s.as_bytes())
            .ok()
            .and_then(|t| t.trim().parse::<u64>().ok())
            .unwrap_or(0),
        _ => 0,
    }
}

// ---------------------------------------------------------------------------
// Constructor & Lifecycle
// ---------------------------------------------------------------------------

fn m_construct(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(this_obj) = vm.this_object() else {
        return Zval::Null;
    };

    let persistent_id = match args.deref_value(0) {
        Some(Zval::Str(s)) if !s.as_bytes().is_empty() => Some(s.to_string_lossy()),
        _ => None,
    };
    let callback = match args.deref_value(1) {
        Some(Zval::Null) | Some(Zval::Undef) | None => None,
        Some(v) => Some(v),
    };
    let connection_str = match args.deref_value(2) {
        Some(Zval::Str(s)) if !s.as_bytes().is_empty() => Some(s.to_string_lossy()),
        _ => None,
    };

    let mut opts = default_options_from_ini(vm);
    let mut parsed_servers = Vec::new();
    if let Some(conn) = &connection_str {
        match parse_connection_str(conn, &mut opts) {
            Ok(srvs) => parsed_servers = srvs,
            Err(msg) => {
                vm.throw_error("MemcachedException", msg);
                return Zval::Null;
            }
        }
    }

    let (state, is_persistent, is_pristine) = if let Some(pid) = &persistent_id {
        let pool_state = vm
            .extension_registry()
            .process_state::<PersistentPools>(b"memcached")
            .ok()
            .flatten();
        if let Some(pools) = pool_state {
            let (arc, is_new) = pools.with(|p| p.get_or_create(pid, opts));
            if is_new && !parsed_servers.is_empty() {
                let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
                for s in parsed_servers {
                    st.add_server(s.host, s.port, s.weight);
                }
            }
            (arc, true, is_new)
        } else {
            let mut st = ClientState::new(opts);
            for s in parsed_servers {
                st.add_server(s.host, s.port, s.weight);
            }
            (Arc::new(Mutex::new(st)), true, true)
        }
    } else {
        let mut st = ClientState::new(opts);
        for s in parsed_servers {
            st.add_server(s.host, s.port, s.weight);
        }
        (Arc::new(Mutex::new(st)), false, true)
    };

    let handle = MemcachedHandle {
        state,
        is_persistent,
        is_pristine: Cell::new(is_pristine),
    };
    let _ = this_obj.attach_native(handle);

    if is_pristine && let Some(cb) = callback {
        let pid_val = match persistent_id {
            Some(s) => Zval::Str(ZStr::from(s)),
            None => Zval::Null,
        };
        let _ = vm.call_value(&cb, vec![Zval::Obj(this_obj), pid_val]);
    }

    Zval::Null
}

fn m_is_persistent(vm: &mut Vm, _args: &mut Arguments) -> Zval {
    Zval::Bool(with_handle(vm, |h| h.is_persistent).unwrap_or(false))
}

fn m_is_pristine(vm: &mut Vm, _args: &mut Arguments) -> Zval {
    Zval::Bool(with_handle(vm, |h| h.is_pristine.get()).unwrap_or(false))
}

fn m_quit(vm: &mut Vm, _args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    st.quit_all();
    Zval::Bool(true)
}

fn m_reset_server_list(vm: &mut Vm, _args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    st.reset_servers();
    Zval::Bool(true)
}

// ---------------------------------------------------------------------------
// Result Introspection
// ---------------------------------------------------------------------------

fn m_get_result_code(vm: &mut Vm, _args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Long(ResultCode::Failure.code());
    };
    let st = arc.lock().unwrap_or_else(|e| e.into_inner());
    Zval::Long(st.last_result.code())
}

fn m_get_result_message(vm: &mut Vm, _args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Str(ZStr::from(b"".as_slice()));
    };
    let st = arc.lock().unwrap_or_else(|e| e.into_inner());
    Zval::Str(ZStr::from(st.last_result.message()))
}

fn m_get_last_error_code(vm: &mut Vm, _args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Long(0);
    };
    let st = arc.lock().unwrap_or_else(|e| e.into_inner());
    Zval::Long(st.last_error_code)
}

fn m_get_last_error_errno(vm: &mut Vm, _args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Long(0);
    };
    let st = arc.lock().unwrap_or_else(|e| e.into_inner());
    Zval::Long(i64::from(st.last_error_errno))
}

fn m_get_last_error_message(vm: &mut Vm, _args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Str(ZStr::from(b"".as_slice()));
    };
    let st = arc.lock().unwrap_or_else(|e| e.into_inner());
    Zval::Str(ZStr::from(st.last_error_msg.as_str()))
}

fn m_get_last_disconnected_server(vm: &mut Vm, _args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let st = arc.lock().unwrap_or_else(|e| e.into_inner());
    match &st.last_disconnected {
        Some((host, port)) => {
            let mut arr = ZArray::new();
            arr.set(
                Key::Str(ZStr::from("host")),
                Zval::Str(ZStr::from(host.as_str())),
            );
            arr.set(Key::Str(ZStr::from("port")), Zval::Long(i64::from(*port)));
            Zval::Arr(ArrayHandle::new(arr))
        }
        None => Zval::Bool(false),
    }
}

// ---------------------------------------------------------------------------
// Retrieval: get / getByKey / getMulti / getDelayed / fetch / fetchAll
// ---------------------------------------------------------------------------

fn m_get(vm: &mut Vm, args: &mut Arguments) -> Zval {
    do_get(vm, None, args, 0)
}

fn m_get_by_key(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let sk = arg_bytes(args, 0).unwrap_or_default();
    do_get(vm, Some(&sk), args, 1)
}

fn do_get(vm: &mut Vm, server_key: Option<&[u8]>, args: &mut Arguments, base: usize) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let Some(key) = arg_bytes(args, base) else {
        return Zval::Bool(false);
    };
    let cache_cb = match args.deref_value(base + 1) {
        Some(Zval::Null) | Some(Zval::Undef) | None => None,
        Some(v) => Some(v),
    };
    let get_flags = arg_long(args, base + 2, 0);
    let extended = (get_flags & GET_EXTENDED) != 0;

    let (res, opts) = {
        let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
        let r = st.execute_get(server_key, &key, extended);
        (r, st.options.clone())
    };

    match res {
        Ok(item) => match codec::decode_value(vm, &item.value, item.flags, &opts) {
            Ok(val) => {
                if extended {
                    let mut arr = ZArray::new();
                    arr.set(Key::Str(ZStr::from("value")), val);
                    arr.set(Key::Str(ZStr::from("cas")), Zval::Long(item.cas as i64));
                    Zval::Arr(ArrayHandle::new(arr))
                } else {
                    val
                }
            }
            Err(code) => {
                let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
                st.set_result(code);
                Zval::Bool(false)
            }
        },
        Err(ResultCode::NotFound) if cache_cb.is_some() => {
            let cb = cache_cb.unwrap();
            let this_obj = match vm.this_object() {
                Some(o) => Zval::Obj(o),
                None => return Zval::Bool(false),
            };
            let out_ref = ZRef::new(Zval::Null);
            let cb_res = vm.call_value(
                &cb,
                vec![
                    this_obj,
                    Zval::Str(ZStr::from(key.as_slice())),
                    Zval::Ref(out_ref.clone()),
                ],
            );
            let accepted = cb_res.as_ref().is_some_and(zval_to_bool);
            if accepted {
                let val = out_ref.get();
                if let Ok((payload, flags)) = codec::encode_value(vm, &val, &opts) {
                    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
                    let _ =
                        st.execute_store(StoreCmd::Set, server_key, &key, &payload, flags, 0, 0);
                }
                if extended {
                    let mut arr = ZArray::new();
                    arr.set(Key::Str(ZStr::from("value")), val);
                    arr.set(Key::Str(ZStr::from("cas")), Zval::Long(0));
                    Zval::Arr(ArrayHandle::new(arr))
                } else {
                    val
                }
            } else {
                Zval::Bool(false)
            }
        }
        Err(_) => Zval::Bool(false),
    }
}

fn m_get_multi(vm: &mut Vm, args: &mut Arguments) -> Zval {
    do_get_multi(vm, None, args, 0)
}

fn m_get_multi_by_key(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let sk = arg_bytes(args, 0).unwrap_or_default();
    do_get_multi(vm, Some(&sk), args, 1)
}

fn extract_key_list(args: &Arguments, idx: usize) -> Option<Vec<Vec<u8>>> {
    let Zval::Arr(arr) = args.deref_value(idx)? else {
        return None;
    };
    let mut keys = Vec::with_capacity(arr.len());
    for (_, v) in arr.iter() {
        let v = v.deref();
        match v {
            Zval::Str(s) => keys.push(s.as_bytes().to_vec()),
            Zval::Long(n) => keys.push(n.to_string().into_bytes()),
            Zval::Double(f) => keys.push(f.to_string().into_bytes()),
            _ => keys.push(zval_to_bytes(&v)),
        }
    }
    Some(keys)
}

fn do_get_multi(vm: &mut Vm, server_key: Option<&[u8]>, args: &mut Arguments, base: usize) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let Some(keys) = extract_key_list(args, base) else {
        return Zval::Bool(false);
    };
    let get_flags = arg_long(args, base + 1, 0);
    let preserve_order = (get_flags & GET_PRESERVE_ORDER) != 0;
    let extended = (get_flags & GET_EXTENDED) != 0;

    let (items, opts, prefix) = {
        let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
        let r = st.execute_get_multi(server_key, &keys, extended);
        match r {
            Ok(items) => (items, st.options.clone(), st.options.prefix_key.clone()),
            Err(_) => return Zval::Bool(false),
        }
    };

    let mut decoded_map: HashMap<Vec<u8>, Zval> = HashMap::with_capacity(items.len());
    for item in items {
        let logical_key = if !prefix.is_empty()
            && let Some(stripped) = item.key.strip_prefix(prefix.as_slice())
        {
            stripped.to_vec()
        } else {
            item.key
        };
        if let Ok(val) = codec::decode_value(vm, &item.value, item.flags, &opts) {
            let entry = if extended {
                let mut sub = ZArray::new();
                sub.set(Key::Str(ZStr::from("value")), val);
                sub.set(Key::Str(ZStr::from("cas")), Zval::Long(item.cas as i64));
                Zval::Arr(ArrayHandle::new(sub))
            } else {
                val
            };
            decoded_map.insert(logical_key, entry);
        }
    }

    let mut out = ZArray::new();
    if preserve_order {
        for k in keys {
            let val = decoded_map.remove(&k).unwrap_or(Zval::Null);
            out.set(Key::Str(ZStr::from(k)), val);
        }
    } else {
        for (k, v) in decoded_map {
            out.set(Key::Str(ZStr::from(k)), v);
        }
    }
    Zval::Arr(ArrayHandle::new(out))
}

fn m_get_delayed(vm: &mut Vm, args: &mut Arguments) -> Zval {
    do_get_delayed(vm, None, args, 0)
}

fn m_get_delayed_by_key(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let sk = arg_bytes(args, 0).unwrap_or_default();
    do_get_delayed(vm, Some(&sk), args, 1)
}

fn do_get_delayed(
    vm: &mut Vm,
    server_key: Option<&[u8]>,
    args: &mut Arguments,
    base: usize,
) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let Some(keys) = extract_key_list(args, base) else {
        return Zval::Bool(false);
    };
    let with_cas = arg_bool(args, base + 1, false);
    let value_cb = match args.deref_value(base + 2) {
        Some(Zval::Null) | Some(Zval::Undef) | None => None,
        Some(v) => Some(v),
    };

    let (items, opts) = {
        let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
        let r = st.execute_get_multi(server_key, &keys, with_cas);
        match r {
            Ok(raw_items) => {
                let mut delayed = Vec::with_capacity(raw_items.len());
                for item in raw_items {
                    let logical_key = st.strip_prefix(&item.key).to_vec();
                    delayed.push(DelayedItem {
                        key: logical_key,
                        value: item.value,
                        flags: item.flags,
                        cas: if with_cas { Some(item.cas) } else { None },
                    });
                }
                (delayed, st.options.clone())
            }
            Err(_) => return Zval::Bool(false),
        }
    };

    if let Some(cb) = value_cb {
        let this_obj = match vm.this_object() {
            Some(o) => Zval::Obj(o),
            None => return Zval::Bool(false),
        };
        for item in items {
            if let Ok(val) = codec::decode_value(vm, &item.value, item.flags, &opts) {
                let row = build_delayed_row(&item.key, val, item.cas);
                let _ = vm.call_value(&cb, vec![this_obj.clone(), row]);
            }
        }
        return Zval::Bool(true);
    }

    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    st.delayed.clear();
    st.delayed.extend(items);
    st.delayed_active = true;
    st.set_result(ResultCode::Success);
    Zval::Bool(true)
}

fn build_delayed_row(key: &[u8], val: Zval, cas: Option<u64>) -> Zval {
    let mut row = ZArray::new();
    row.set(Key::Str(ZStr::from("key")), Zval::Str(ZStr::from(key)));
    row.set(Key::Str(ZStr::from("value")), val);
    if let Some(c) = cas {
        row.set(Key::Str(ZStr::from("cas")), Zval::Long(c as i64));
    }
    Zval::Arr(ArrayHandle::new(row))
}

fn m_fetch(vm: &mut Vm, _args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let (item_opt, opts) = {
        let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
        if !st.delayed_active {
            st.set_result(ResultCode::End);
            return Zval::Bool(false);
        }
        let item = st.delayed.pop_front();
        if item.is_none() {
            st.delayed_active = false;
            st.set_result(ResultCode::End);
        } else {
            st.set_result(ResultCode::Success);
        }
        (item, st.options.clone())
    };
    let Some(item) = item_opt else {
        return Zval::Bool(false);
    };
    match codec::decode_value(vm, &item.value, item.flags, &opts) {
        Ok(val) => build_delayed_row(&item.key, val, item.cas),
        Err(code) => {
            let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
            st.set_result(code);
            Zval::Bool(false)
        }
    }
}

fn m_fetch_all(vm: &mut Vm, _args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let (items, opts) = {
        let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
        if !st.delayed_active {
            st.set_result(ResultCode::End);
            return Zval::Bool(false);
        }
        let drained: Vec<DelayedItem> = st.delayed.drain(..).collect();
        st.delayed_active = false;
        st.set_result(ResultCode::Success);
        (drained, st.options.clone())
    };
    let mut out = ZArray::new();
    for item in items {
        if let Ok(val) = codec::decode_value(vm, &item.value, item.flags, &opts) {
            out.push(build_delayed_row(&item.key, val, item.cas));
        }
    }
    Zval::Arr(ArrayHandle::new(out))
}

// ---------------------------------------------------------------------------
// Storage: set / add / replace / cas / setMulti
// ---------------------------------------------------------------------------

fn do_store(
    vm: &mut Vm,
    cmd: StoreCmd,
    server_key: Option<&[u8]>,
    cas: u64,
    args: &mut Arguments,
    base: usize,
) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let Some(key) = arg_bytes(args, base) else {
        return Zval::Bool(false);
    };
    let Some(val) = args.deref_value(base + 1) else {
        return Zval::Bool(false);
    };
    let expiration = arg_long(args, base + 2, 0).max(0) as u32;

    let opts = {
        let st = arc.lock().unwrap_or_else(|e| e.into_inner());
        st.options.clone()
    };

    let (payload, flags) = match codec::encode_value(vm, &val, &opts) {
        Ok(p) => p,
        Err(code) => {
            let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
            st.set_result(code);
            return Zval::Bool(false);
        }
    };

    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    Zval::Bool(
        st.execute_store(cmd, server_key, &key, &payload, flags, expiration, cas)
            .is_ok(),
    )
}

fn m_set(vm: &mut Vm, args: &mut Arguments) -> Zval {
    do_store(vm, StoreCmd::Set, None, 0, args, 0)
}
fn m_set_by_key(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let sk = arg_bytes(args, 0).unwrap_or_default();
    do_store(vm, StoreCmd::Set, Some(&sk), 0, args, 1)
}
fn m_add(vm: &mut Vm, args: &mut Arguments) -> Zval {
    do_store(vm, StoreCmd::Add, None, 0, args, 0)
}
fn m_add_by_key(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let sk = arg_bytes(args, 0).unwrap_or_default();
    do_store(vm, StoreCmd::Add, Some(&sk), 0, args, 1)
}
fn m_replace(vm: &mut Vm, args: &mut Arguments) -> Zval {
    do_store(vm, StoreCmd::Replace, None, 0, args, 0)
}
fn m_replace_by_key(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let sk = arg_bytes(args, 0).unwrap_or_default();
    do_store(vm, StoreCmd::Replace, Some(&sk), 0, args, 1)
}
fn m_cas(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let cas = args
        .deref_value(0)
        .map(|v| parse_cas_token(&v))
        .unwrap_or(0);
    do_store(vm, StoreCmd::Cas, None, cas, args, 1)
}
fn m_cas_by_key(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let cas = args
        .deref_value(0)
        .map(|v| parse_cas_token(&v))
        .unwrap_or(0);
    let sk = arg_bytes(args, 1).unwrap_or_default();
    do_store(vm, StoreCmd::Cas, Some(&sk), cas, args, 2)
}

fn m_set_multi(vm: &mut Vm, args: &mut Arguments) -> Zval {
    do_set_multi(vm, None, args, 0)
}

fn m_set_multi_by_key(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let sk = arg_bytes(args, 0).unwrap_or_default();
    do_set_multi(vm, Some(&sk), args, 1)
}

fn do_set_multi(vm: &mut Vm, server_key: Option<&[u8]>, args: &mut Arguments, base: usize) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let Some(Zval::Arr(items)) = args.deref_value(base) else {
        return Zval::Bool(false);
    };
    let expiration = arg_long(args, base + 1, 0).max(0) as u32;

    let opts = {
        let st = arc.lock().unwrap_or_else(|e| e.into_inner());
        st.options.clone()
    };

    let mut encoded = Vec::with_capacity(items.len());
    for (k, v) in items.iter() {
        let key_bytes = match &*k {
            Key::Int(i) => i.to_string().into_bytes(),
            Key::Str(s) => s.as_bytes().to_vec(),
        };
        let (payload, flags) = match codec::encode_value(vm, &v, &opts) {
            Ok(p) => p,
            Err(code) => {
                let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
                st.set_result(code);
                return Zval::Bool(false);
            }
        };
        encoded.push((key_bytes, payload, flags));
    }

    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    let mut all_ok = true;
    for (key, payload, flags) in encoded {
        if st
            .execute_store(
                StoreCmd::Set,
                server_key,
                &key,
                &payload,
                flags,
                expiration,
                0,
            )
            .is_err()
        {
            all_ok = false;
        }
    }
    Zval::Bool(all_ok)
}

// ---------------------------------------------------------------------------
// Append / Prepend / Increment / Decrement / Touch / Delete / Flush
// ---------------------------------------------------------------------------

fn do_append_prepend(
    vm: &mut Vm,
    cmd: StoreCmd,
    server_key: Option<&[u8]>,
    args: &mut Arguments,
    base: usize,
) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let Some(key) = arg_bytes(args, base) else {
        return Zval::Bool(false);
    };
    let Some(val) = arg_bytes(args, base + 1) else {
        return Zval::Bool(false);
    };
    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    if st.options.compression {
        vm.warn("Memcached::append()/prepend(): cannot append/prepend with compression turned on");
        st.set_result(ResultCode::Failure);
        return Zval::Null;
    }
    Zval::Bool(
        st.execute_store(cmd, server_key, &key, &val, 0, 0, 0)
            .is_ok(),
    )
}

fn m_append(vm: &mut Vm, args: &mut Arguments) -> Zval {
    do_append_prepend(vm, StoreCmd::Append, None, args, 0)
}
fn m_append_by_key(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let sk = arg_bytes(args, 0).unwrap_or_default();
    do_append_prepend(vm, StoreCmd::Append, Some(&sk), args, 1)
}
fn m_prepend(vm: &mut Vm, args: &mut Arguments) -> Zval {
    do_append_prepend(vm, StoreCmd::Prepend, None, args, 0)
}
fn m_prepend_by_key(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let sk = arg_bytes(args, 0).unwrap_or_default();
    do_append_prepend(vm, StoreCmd::Prepend, Some(&sk), args, 1)
}

fn do_incr_decr(
    vm: &mut Vm,
    is_incr: bool,
    server_key: Option<&[u8]>,
    args: &mut Arguments,
    base: usize,
) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let Some(key) = arg_bytes(args, base) else {
        return Zval::Bool(false);
    };
    let offset = arg_long(args, base + 1, 1);
    if offset < 0 {
        vm.warn("Memcached::increment()/decrement(): offset has to be > 0");
        return Zval::Bool(false);
    }
    let has_initial = args.len() > base + 2;
    let initial = if has_initial {
        Some(arg_long(args, base + 2, 0).max(0) as u64)
    } else {
        None
    };
    let expiry = arg_long(args, base + 3, 0).max(0) as u32;

    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    match st.execute_incr_decr(is_incr, server_key, &key, offset as u64, initial, expiry) {
        Ok(val) => Zval::Long(val as i64),
        Err(_) => Zval::Bool(false),
    }
}

fn m_increment(vm: &mut Vm, args: &mut Arguments) -> Zval {
    do_incr_decr(vm, true, None, args, 0)
}
fn m_increment_by_key(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let sk = arg_bytes(args, 0).unwrap_or_default();
    do_incr_decr(vm, true, Some(&sk), args, 1)
}
fn m_decrement(vm: &mut Vm, args: &mut Arguments) -> Zval {
    do_incr_decr(vm, false, None, args, 0)
}
fn m_decrement_by_key(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let sk = arg_bytes(args, 0).unwrap_or_default();
    do_incr_decr(vm, false, Some(&sk), args, 1)
}

fn m_touch(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let Some(key) = arg_bytes(args, 0) else {
        return Zval::Bool(false);
    };
    let exp = arg_long(args, 1, 0).max(0) as u32;
    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    Zval::Bool(st.execute_touch(None, &key, exp).is_ok())
}

fn m_touch_by_key(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let sk = arg_bytes(args, 0).unwrap_or_default();
    let Some(key) = arg_bytes(args, 1) else {
        return Zval::Bool(false);
    };
    let exp = arg_long(args, 2, 0).max(0) as u32;
    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    Zval::Bool(st.execute_touch(Some(&sk), &key, exp).is_ok())
}

fn m_delete(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let Some(key) = arg_bytes(args, 0) else {
        return Zval::Bool(false);
    };
    let time = arg_long(args, 1, 0).max(0) as u32;
    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    Zval::Bool(st.execute_delete(None, &key, time).is_ok())
}

fn m_delete_by_key(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let sk = arg_bytes(args, 0).unwrap_or_default();
    let Some(key) = arg_bytes(args, 1) else {
        return Zval::Bool(false);
    };
    let time = arg_long(args, 2, 0).max(0) as u32;
    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    Zval::Bool(st.execute_delete(Some(&sk), &key, time).is_ok())
}

fn do_delete_multi(
    vm: &mut Vm,
    server_key: Option<&[u8]>,
    args: &mut Arguments,
    base: usize,
) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Arr(ArrayHandle::new(ZArray::new()));
    };
    let Some(keys) = extract_key_list(args, base) else {
        return Zval::Arr(ArrayHandle::new(ZArray::new()));
    };
    let time = arg_long(args, base + 1, 0).max(0) as u32;

    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = ZArray::new();
    for k in keys {
        let val = match st.execute_delete(server_key, &k, time) {
            Ok(()) => Zval::Bool(true),
            Err(code) => Zval::Long(code.code()),
        };
        out.set(Key::Str(ZStr::from(k)), val);
    }
    Zval::Arr(ArrayHandle::new(out))
}

fn m_delete_multi(vm: &mut Vm, args: &mut Arguments) -> Zval {
    do_delete_multi(vm, None, args, 0)
}
fn m_delete_multi_by_key(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let sk = arg_bytes(args, 0).unwrap_or_default();
    do_delete_multi(vm, Some(&sk), args, 1)
}

fn m_flush(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let delay = arg_long(args, 0, 0).max(0) as u32;
    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    Zval::Bool(st.execute_flush(delay).is_ok())
}

fn m_flush_buffers(vm: &mut Vm, _args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    Zval::Bool(st.flush_buffers().is_ok())
}

// ---------------------------------------------------------------------------
// Server Pool, Stats, Version, Keys, Virtual Buckets
// ---------------------------------------------------------------------------

fn m_add_server(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let Some(host_bytes) = arg_bytes(args, 0) else {
        return Zval::Bool(false);
    };
    let host = String::from_utf8_lossy(&host_bytes).into_owned();
    let port = arg_long(args, 1, 11211).clamp(0, u16::MAX as i64) as u16;
    let weight = arg_long(args, 2, 0).max(0) as u32;

    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    Zval::Bool(st.add_server(host, port, weight))
}

fn m_add_servers(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let Some(Zval::Arr(list)) = args.deref_value(0) else {
        return Zval::Bool(false);
    };
    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    for (_, entry) in list.iter() {
        let Zval::Arr(sub) = entry.deref() else {
            return Zval::Bool(false);
        };
        let mut iter = sub.iter();
        let Some((_, h_val)) = iter.next() else {
            return Zval::Bool(false);
        };
        let host = String::from_utf8_lossy(&zval_to_bytes(&h_val)).into_owned();
        let port = iter
            .next()
            .map(|(_, v)| zval_to_long(&v).clamp(0, u16::MAX as i64) as u16)
            .unwrap_or(11211);
        let weight = iter
            .next()
            .map(|(_, v)| zval_to_long(&v).max(0) as u32)
            .unwrap_or(0);
        st.add_server(host, port, weight);
    }
    Zval::Bool(true)
}

fn server_to_php_array(host: &str, port: u16, weight: u32) -> Zval {
    let mut arr = ZArray::new();
    arr.set(Key::Str(ZStr::from("host")), Zval::Str(ZStr::from(host)));
    arr.set(Key::Str(ZStr::from("port")), Zval::Long(i64::from(port)));
    arr.set(
        Key::Str(ZStr::from("weight")),
        Zval::Long(i64::from(weight)),
    );
    Zval::Arr(ArrayHandle::new(arr))
}

fn m_get_server_list(vm: &mut Vm, _args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Arr(ArrayHandle::new(ZArray::new()));
    };
    let st = arc.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = ZArray::new();
    for s in &st.servers {
        out.push(server_to_php_array(&s.host, s.port, s.weight));
    }
    Zval::Arr(ArrayHandle::new(out))
}

fn m_get_server_by_key(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let Some(sk) = arg_bytes(args, 0) else {
        return Zval::Bool(false);
    };
    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    let Some(idx) = st.pick_server(&sk) else {
        st.set_result(ResultCode::NoServers);
        return Zval::Bool(false);
    };
    let s = &st.servers[idx];
    let res = server_to_php_array(&s.host, s.port, s.weight);
    st.set_result(ResultCode::Success);
    res
}

fn m_get_stats(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let stat_arg = arg_bytes(args, 0).map(|b| String::from_utf8_lossy(&b).into_owned());
    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    match st.execute_stats(stat_arg.as_deref()) {
        Ok(list) => {
            let mut out = ZArray::new();
            for (srv_key, entries) in list {
                let mut sub = ZArray::new();
                for (k, v) in entries {
                    let val = if let Ok(n) = v.parse::<i64>() {
                        Zval::Long(n)
                    } else if let Ok(f) = v.parse::<f64>() {
                        Zval::Double(f)
                    } else {
                        Zval::Str(ZStr::from(v))
                    };
                    sub.set(Key::Str(ZStr::from(k)), val);
                }
                out.set(
                    Key::Str(ZStr::from(srv_key)),
                    Zval::Arr(ArrayHandle::new(sub)),
                );
            }
            Zval::Arr(ArrayHandle::new(out))
        }
        Err(_) => Zval::Bool(false),
    }
}

fn m_get_version(vm: &mut Vm, _args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    match st.execute_version() {
        Ok(list) => {
            let mut out = ZArray::new();
            for (srv_key, ver) in list {
                out.set(Key::Str(ZStr::from(srv_key)), Zval::Str(ZStr::from(ver)));
            }
            Zval::Arr(ArrayHandle::new(out))
        }
        Err(_) => Zval::Bool(false),
    }
}

fn m_get_all_keys(vm: &mut Vm, _args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    match st.execute_all_keys() {
        Ok(keys) => {
            let mut out = ZArray::new();
            for k in keys {
                out.push(Zval::Str(ZStr::from(k)));
            }
            Zval::Arr(ArrayHandle::new(out))
        }
        Err(_) => Zval::Bool(false),
    }
}

fn m_set_bucket(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let Some(Zval::Arr(host_map)) = args.deref_value(0) else {
        return Zval::Bool(false);
    };
    let forward_map = match args.deref_value(1) {
        Some(Zval::Arr(a)) => Some(a),
        _ => None,
    };
    let replicas = arg_long(args, 2, 0).max(0) as u32;

    let mut buckets = Vec::with_capacity(host_map.len());
    for (_, v) in host_map.iter() {
        buckets.push(zval_to_long(&v).max(0) as usize);
    }
    let forward = match forward_map {
        Some(fm) => fm
            .iter()
            .map(|(_, v)| match v.deref() {
                Zval::Null => None,
                other => Some(zval_to_long(&other).max(0) as usize),
            })
            .collect(),
        None => Vec::new(),
    };

    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    st.virtual_buckets = Some(VirtualBucketTable { buckets, forward });
    st.options.number_of_replicas = replicas;
    st.options.distribution = Distribution::VirtualBucket;
    st.set_result(ResultCode::Success);
    Zval::Bool(true)
}

// ---------------------------------------------------------------------------
// Options, SASL, Encoding Key
// ---------------------------------------------------------------------------

fn m_get_option(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let opt = arg_long(args, 0, -1);
    let st = arc.lock().unwrap_or_else(|e| e.into_inner());
    let o = &st.options;
    match opt {
        OPT_COMPRESSION => Zval::Bool(o.compression),
        OPT_COMPRESSION_TYPE => Zval::Long(o.compression_type.to_const()),
        OPT_PREFIX_KEY => Zval::Str(ZStr::from(o.prefix_key.as_slice())),
        OPT_SERIALIZER => Zval::Long(o.serializer.to_const()),
        OPT_USER_FLAGS => Zval::Long(i64::from(o.user_flags)),
        OPT_STORE_RETRY_COUNT => Zval::Long(o.store_retry_count),
        OPT_HASH => Zval::Long(o.hash.to_const()),
        OPT_DISTRIBUTION => Zval::Long(o.distribution.to_const()),
        OPT_LIBKETAMA_COMPATIBLE => Zval::Bool(o.libketama_compatible),
        OPT_LIBKETAMA_HASH => Zval::Bool(o.hash == HashAlgo::Md5),
        OPT_TCP_KEEPALIVE => Zval::Bool(o.tcp_keepalive),
        OPT_BUFFER_WRITES => Zval::Bool(o.buffer_writes),
        OPT_BINARY_PROTOCOL => Zval::Bool(o.binary_protocol),
        OPT_NO_BLOCK => Zval::Bool(o.no_block),
        OPT_TCP_NODELAY => Zval::Bool(o.tcp_nodelay),
        OPT_SOCKET_SEND_SIZE => Zval::Long(o.socket_send_size),
        OPT_SOCKET_RECV_SIZE => Zval::Long(o.socket_recv_size),
        OPT_CONNECT_TIMEOUT => Zval::Long(o.connect_timeout_ms),
        OPT_RETRY_TIMEOUT => Zval::Long(o.retry_timeout_s),
        OPT_DEAD_TIMEOUT => Zval::Long(o.dead_timeout_s),
        OPT_SEND_TIMEOUT => Zval::Long(o.send_timeout_us),
        OPT_RECV_TIMEOUT => Zval::Long(o.recv_timeout_us),
        OPT_POLL_TIMEOUT => Zval::Long(o.poll_timeout_ms),
        OPT_CACHE_LOOKUPS => Zval::Bool(o.cache_lookups),
        OPT_SERVER_FAILURE_LIMIT => Zval::Long(o.server_failure_limit),
        OPT_SERVER_TIMEOUT_LIMIT => Zval::Long(o.server_timeout_limit),
        OPT_AUTO_EJECT_HOSTS => Zval::Bool(o.auto_eject_hosts),
        OPT_HASH_WITH_PREFIX_KEY => Zval::Bool(o.hash_with_prefix_key),
        OPT_NOREPLY => Zval::Bool(o.noreply),
        OPT_SORT_HOSTS => Zval::Bool(o.sort_hosts),
        OPT_VERIFY_KEY => Zval::Bool(o.verify_key),
        OPT_USE_UDP => Zval::Bool(o.use_udp),
        OPT_NUMBER_OF_REPLICAS => Zval::Long(i64::from(o.number_of_replicas)),
        OPT_RANDOMIZE_REPLICA_READ => Zval::Bool(o.randomize_replica_read),
        OPT_REMOVE_FAILED_SERVERS => Zval::Bool(o.remove_failed_servers),
        _ => Zval::Bool(false),
    }
}

fn apply_option(st: &mut ClientState, opt: i64, val: &Zval) -> bool {
    let v = val.deref();
    match opt {
        OPT_COMPRESSION => st.options.compression = zval_to_bool(&v),
        OPT_COMPRESSION_TYPE => {
            let Some(ct) = CompressionType::from_const(zval_to_long(&v)) else {
                return false;
            };
            st.options.compression_type = ct;
        }
        OPT_PREFIX_KEY => {
            let bytes = zval_to_bytes(&v);
            if bytes.len() > 128 {
                return false;
            }
            st.options.prefix_key = bytes;
        }
        OPT_SERIALIZER => {
            let Some(ser) = Serializer::from_const(zval_to_long(&v)) else {
                return false;
            };
            st.options.serializer = ser;
        }
        OPT_USER_FLAGS => st.options.user_flags = zval_to_long(&v) as u32,
        OPT_STORE_RETRY_COUNT => st.options.store_retry_count = zval_to_long(&v).max(0),
        OPT_HASH => {
            let Some(h) = HashAlgo::from_const(zval_to_long(&v)) else {
                return false;
            };
            st.options.hash = h;
        }
        OPT_DISTRIBUTION => match zval_to_long(&v) {
            DISTRIBUTION_MODULA => st.options.distribution = Distribution::Modula,
            DISTRIBUTION_CONSISTENT => {
                st.options.distribution = Distribution::Consistent;
                st.continuum_dirty = true;
            }
            DISTRIBUTION_VIRTUAL_BUCKET => st.options.distribution = Distribution::VirtualBucket,
            _ => return false,
        },
        OPT_LIBKETAMA_COMPATIBLE => {
            st.options.apply_libketama_compatible(zval_to_bool(&v));
            st.continuum_dirty = true;
        }
        OPT_LIBKETAMA_HASH => {
            if zval_to_bool(&v) {
                st.options.hash = HashAlgo::Md5;
            }
        }
        OPT_TCP_KEEPALIVE => st.options.tcp_keepalive = zval_to_bool(&v),
        OPT_BUFFER_WRITES => st.options.buffer_writes = zval_to_bool(&v),
        OPT_BINARY_PROTOCOL => st.options.binary_protocol = zval_to_bool(&v),
        OPT_NO_BLOCK => st.options.no_block = zval_to_bool(&v),
        OPT_TCP_NODELAY => st.options.tcp_nodelay = zval_to_bool(&v),
        OPT_SOCKET_SEND_SIZE => st.options.socket_send_size = zval_to_long(&v),
        OPT_SOCKET_RECV_SIZE => st.options.socket_recv_size = zval_to_long(&v),
        OPT_CONNECT_TIMEOUT => st.options.connect_timeout_ms = zval_to_long(&v),
        OPT_RETRY_TIMEOUT => st.options.retry_timeout_s = zval_to_long(&v),
        OPT_DEAD_TIMEOUT => st.options.dead_timeout_s = zval_to_long(&v),
        OPT_SEND_TIMEOUT => st.options.send_timeout_us = zval_to_long(&v),
        OPT_RECV_TIMEOUT => st.options.recv_timeout_us = zval_to_long(&v),
        OPT_POLL_TIMEOUT => st.options.poll_timeout_ms = zval_to_long(&v),
        OPT_CACHE_LOOKUPS => st.options.cache_lookups = zval_to_bool(&v),
        OPT_SERVER_FAILURE_LIMIT => st.options.server_failure_limit = zval_to_long(&v).max(0),
        OPT_SERVER_TIMEOUT_LIMIT => st.options.server_timeout_limit = zval_to_long(&v).max(0),
        OPT_AUTO_EJECT_HOSTS => st.options.auto_eject_hosts = zval_to_bool(&v),
        OPT_HASH_WITH_PREFIX_KEY => st.options.hash_with_prefix_key = zval_to_bool(&v),
        OPT_NOREPLY => st.options.noreply = zval_to_bool(&v),
        OPT_SORT_HOSTS => st.options.sort_hosts = zval_to_bool(&v),
        OPT_VERIFY_KEY => st.options.verify_key = zval_to_bool(&v),
        OPT_USE_UDP => st.options.use_udp = zval_to_bool(&v),
        OPT_NUMBER_OF_REPLICAS => st.options.number_of_replicas = zval_to_long(&v).max(0) as u32,
        OPT_RANDOMIZE_REPLICA_READ => st.options.randomize_replica_read = zval_to_bool(&v),
        OPT_REMOVE_FAILED_SERVERS => {
            st.options.remove_failed_servers = zval_to_bool(&v);
            if zval_to_bool(&v) {
                st.options.auto_eject_hosts = true;
            }
        }
        _ => return false,
    }
    true
}

fn m_set_option(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let opt = arg_long(args, 0, -1);
    let Some(val) = args.deref_value(1) else {
        return Zval::Bool(false);
    };
    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    let ok = apply_option(&mut st, opt, &val);
    st.set_result(if ok {
        ResultCode::Success
    } else {
        ResultCode::InvalidArguments
    });
    Zval::Bool(ok)
}

fn m_set_options(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let Some(Zval::Arr(map)) = args.deref_value(0) else {
        return Zval::Bool(false);
    };
    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    let mut all_ok = true;
    for (k, v) in map.iter() {
        let opt = match &*k {
            Key::Int(i) => *i,
            Key::Str(s) => std::str::from_utf8(s.as_bytes())
                .ok()
                .and_then(|t| t.parse::<i64>().ok())
                .unwrap_or(-1),
        };
        if !apply_option(&mut st, opt, &v) {
            all_ok = false;
        }
    }
    st.set_result(if all_ok {
        ResultCode::Success
    } else {
        ResultCode::InvalidArguments
    });
    Zval::Bool(all_ok)
}

fn m_set_sasl_auth_data(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let user = arg_bytes(args, 0)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let pass = arg_bytes(args, 1)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    st.sasl_creds = Some((user, pass));
    for s in &mut st.servers {
        s.sasl_authenticated = false;
    }
    st.set_result(ResultCode::Success);
    Zval::Bool(true)
}

fn m_set_encoding_key(vm: &mut Vm, args: &mut Arguments) -> Zval {
    let Some(arc) = get_state_arc(vm) else {
        return Zval::Bool(false);
    };
    let key = arg_bytes(args, 0).unwrap_or_default();
    let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
    st.options.encoding_key = if key.is_empty() { None } else { Some(key) };
    st.set_result(ResultCode::Success);
    Zval::Bool(true)
}
