//! PHP binding for the phpredis API. Protocol values stay separate from PHP
//! values so queued replies can be converted outside the native object borrow.

mod admin;
mod arguments;
#[cfg(any(feature = "ext-redis-igbinary", feature = "ext-redis-msgpack"))]
mod binary;
mod cluster;
mod commands;
mod compression;
mod connection;
mod declarations;
mod geo;
mod hash_fields;
mod pool;
mod pop;
mod pubsub;
mod sentinel;
pub(super) mod session;
mod shard;
mod sort;
mod streams;
mod vector;

use std::collections::HashMap;
use std::rc::Rc;

use redis::{Cmd, Value};

use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::class::ClassEntry;
use crate::extension::{Dependency, DependencyKind, ExtensionDefinition, IniAccess, IniDefinition};
use crate::object::{Extra, NativeData, ZObj};
use crate::resource::{ContextData, ResourceKind, make_resource};
use crate::vm::Vm;
use crate::vm::ops::{to_double, to_long, truthy};
use crate::zval::Zval;

use super::{arg, has_arg};
use connection::{Connection, Endpoint, Result, timeout};

#[cfg(feature = "ext-redis-igbinary")]
pub(super) use binary::igbinary::DEFINITION as IGBINARY;
#[cfg(feature = "ext-redis-msgpack")]
pub(super) use binary::msgpack::DEFINITION as MSGPACK;

const FALSE: Zval = Zval::Bool(false);
const ATOMIC: i64 = 0;
const MULTI: i64 = 1;
const PIPELINE: i64 = 2;
const SERIALIZER_PHP: i64 = 1;
const SERIALIZER_IGBINARY: i64 = 2;
const SERIALIZER_MSGPACK: i64 = 3;
const SERIALIZER_JSON: i64 = 4;

fn list(values: Vec<Zval>) -> Zval {
    ZArray::from_list(values).into()
}

const fn ini(name: &'static str, default: &'static str) -> IniDefinition {
    IniDefinition {
        name,
        default: Some(default.as_bytes()),
        access: IniAccess::ALL,
        on_modify: None,
    }
}

fn module_info(version: &str) -> crate::extension::InfoRows {
    let serializers = [
        "php",
        "json",
        #[cfg(feature = "ext-redis-igbinary")]
        "igbinary",
        #[cfg(feature = "ext-redis-msgpack")]
        "msgpack",
    ];
    let mut rows = crate::builtins::ext_kit::info_rows(&[
        ("Redis Support", "enabled"),
        ("Redis Version", version),
        ("Redis Sentinel Version", "1.0"),
        ("Available serializers", &serializers.join(", ")),
    ]);
    let compression: &[&str] = &[
        #[cfg(feature = "ext-redis-lzf")]
        "lzf",
        #[cfg(feature = "ext-redis-zstd")]
        "zstd",
        #[cfg(feature = "ext-redis-lz4")]
        "lz4",
    ];
    if !compression.is_empty() {
        rows.push(("Available compression", compression.join(", ")));
    }
    rows
}

pub(super) const DEFINITION: ExtensionDefinition = ExtensionDefinition::new("redis")
    .with_info(|_, m| module_info(m.version()))
    .with_version(|| "6.3.0")
    .with_dependencies(&[
        #[cfg(feature = "ext-redis-igbinary")]
        Dependency {
            name: "igbinary",
            kind: DependencyKind::Required,
        },
        #[cfg(feature = "ext-redis-msgpack")]
        Dependency {
            name: "msgpack",
            kind: DependencyKind::Required,
        },
        Dependency {
            name: "json",
            kind: DependencyKind::Required,
        },
        Dependency {
            name: "session",
            kind: DependencyKind::Required,
        },
    ])
    .with_classes(declarations::CLASSES)
    .with_method_arguments(&arguments::RULES)
    .with_ini(&[
        ini("redis.arrays.algorithm", ""),
        ini("redis.arrays.auth", ""),
        ini("redis.arrays.autorehash", "0"),
        ini("redis.arrays.connecttimeout", "0"),
        ini("redis.arrays.distributor", ""),
        ini("redis.arrays.functions", ""),
        ini("redis.arrays.hosts", ""),
        ini("redis.arrays.index", "0"),
        ini("redis.arrays.lazyconnect", "0"),
        ini("redis.arrays.names", ""),
        ini("redis.arrays.pconnect", "0"),
        ini("redis.arrays.previous", ""),
        ini("redis.arrays.readtimeout", "0"),
        ini("redis.arrays.retryinterval", "0"),
        ini("redis.arrays.consistent", "0"),
        ini("redis.clusters.cache_slots", "0"),
        ini("redis.clusters.auth", ""),
        ini("redis.clusters.persistent", "0"),
        ini("redis.clusters.read_timeout", "0"),
        ini("redis.clusters.seeds", ""),
        ini("redis.clusters.timeout", "0"),
        ini("redis.pconnect.pooling_enabled", "1"),
        ini("redis.pconnect.connection_limit", "0"),
        ini("redis.pconnect.echo_check_liveness", "1"),
        ini("redis.pconnect.pool_detect_dirty", "0"),
        ini("redis.pconnect.pool_poll_timeout", "0"),
        ini("redis.pconnect.pool_pattern", ""),
        ini("redis.session.locking_enabled", "0"),
        ini("redis.session.lock_expire", "0"),
        ini("redis.session.lock_retries", "100"),
        ini("redis.session.lock_wait_time", "20000"),
        ini("redis.session.lock_failure_readonly", "0"),
        ini("redis.session.early_refresh", "0"),
        ini("redis.session.compression", "none"),
        ini("redis.session.compression_level", "3"),
    ]);

#[derive(Clone, Default)]
struct Options {
    serializer: i64,
    prefix: Vec<u8>,
    scan_retry: bool,
    scan_prefix: bool,
    reply_literal: bool,
    null_multibulk: bool,
    pack_ignore_numbers: bool,
    compression: i64,
    compression_level: i64,
    keepalive: i64,
    retries: Option<i64>,
    backoff_algorithm: i64,
    backoff_base: i64,
    backoff_cap: i64,
}

impl Options {
    fn reconnect_delay(&self, vm: &mut Vm, attempt: i64, previous: &mut i64) -> u64 {
        let base = self.backoff_base;
        let cap = self.backoff_cap;
        let exponential = base.saturating_mul(1 << attempt.min(10)).min(cap);
        let delay = match self.backoff_algorithm {
            0 if attempt == 0 => vm.rand.next_range(0, base).min(cap),
            1 => {
                let bound = previous.saturating_mul(3);
                *previous = vm.rand.next_range(base.min(bound), base.max(bound));
                (*previous).min(cap)
            }
            2 => vm.rand.next_range(0, exponential),
            3 => exponential / 2 + vm.rand.next_range(0, exponential) / 2,
            4 => exponential,
            5 => vm.rand.next_range(0, base).min(cap),
            _ => base.min(cap),
        };
        delay as u64
    }

    fn key(&self, key: &[u8]) -> Vec<u8> {
        let mut prefixed = self.prefix.clone();
        prefixed.extend_from_slice(key);
        prefixed
    }

    fn serialize(&self, vm: &mut Vm, value: &Zval) -> Option<Vec<u8>> {
        match self.serializer {
            SERIALIZER_PHP => super::serialize::serialize_value(vm, value).map(|v| v.to_vec()),
            #[cfg(feature = "ext-redis-igbinary")]
            SERIALIZER_IGBINARY => binary::igbinary::serialize(vm, value),
            #[cfg(feature = "ext-redis-msgpack")]
            SERIALIZER_MSGPACK => binary::msgpack::serialize(vm, value),
            SERIALIZER_JSON => {
                let encoded = super::json::encode_value(vm, value, super::json::HEX_TAG);
                vm.exception.is_none().then(|| encoded.unwrap_or_default())
            }
            _ => match value {
                Zval::Arr(_) => Some(b"Array".to_vec()),
                Zval::Obj(_) => Some(b"Object".to_vec()),
                _ => vm.to_zstr(value).map(|v| v.to_vec()),
            },
        }
    }

    fn pack(&self, vm: &mut Vm, value: &Zval) -> Option<Vec<u8>> {
        if self.pack_ignore_numbers && matches!(value, Zval::Long(_) | Zval::Double(_)) {
            vm.to_zstr(value).map(|v| v.to_vec())
        } else {
            let bytes = self.serialize(vm, value)?;
            Some(
                compression::compress(self.compression, self.compression_level, &bytes)
                    .unwrap_or(bytes),
            )
        }
    }

    fn unserialize(&self, vm: &mut Vm, bytes: &[u8]) -> Option<Zval> {
        match self.serializer {
            SERIALIZER_PHP => super::serialize::unserialize_embedded(vm, bytes),
            #[cfg(feature = "ext-redis-igbinary")]
            SERIALIZER_IGBINARY => binary::igbinary::unserialize(vm, bytes),
            #[cfg(feature = "ext-redis-msgpack")]
            SERIALIZER_MSGPACK => binary::msgpack::unserialize(vm, bytes),
            SERIALIZER_JSON => {
                super::json::decode(vm, bytes, super::json::OBJECT_AS_ARRAY, 512, true).ok()
            }
            _ => Some(Zval::from(bytes)),
        }
    }

    fn unpack(&self, vm: &mut Vm, bytes: Vec<u8>) -> Zval {
        if self.pack_ignore_numbers
            && (self.serializer != 0 || self.compression != 0)
            && let Ok(text) = std::str::from_utf8(&bytes)
        {
            if let Ok(value) = text.parse::<i64>() {
                return Zval::Long(value);
            }
            if let Ok(value) = text.parse::<f64>()
                && value.is_finite()
            {
                return Zval::Double(value);
            }
        }
        let bytes = compression::decompress(self.compression, &bytes).unwrap_or(bytes);
        self.unserialize(vm, &bytes)
            .unwrap_or_else(|| Zval::from(bytes))
    }
}

#[derive(Clone)]
struct Settings {
    host: Vec<u8>,
    endpoint: Endpoint,
    connect_timeout: f64,
    read_timeout: f64,
    auth: Vec<Vec<u8>>,
    context: Option<Zval>,
    persistent: bool,
    sentinel: bool,
    id: Option<Vec<u8>>,
}

impl Default for Settings {
    fn default() -> Self {
        Self::new(b"127.0.0.1".to_vec(), 6379)
    }
}

impl Settings {
    fn new(host: Vec<u8>, port: u16) -> Self {
        Self {
            endpoint: Endpoint::new(&host, port),
            host,
            connect_timeout: 0.0,
            read_timeout: 0.0,
            auth: Vec::new(),
            context: None,
            persistent: false,
            sentinel: false,
            id: None,
        }
    }

    fn pool_key(&self, vm: &Vm) -> Option<pool::Key> {
        if !self.persistent || self.context.is_some() {
            return None;
        }
        let pooling = vm.ini_on(b"redis.pconnect.pooling_enabled");
        let distinguish_id = vm
            .ini
            .get(b"redis.pconnect.pool_pattern".as_slice())
            .is_some_and(|pattern| pattern.contains(&b'i'));
        let id = if pooling {
            distinguish_id.then(|| self.id.clone()).flatten()
        } else {
            Some(
                self.id
                    .clone()
                    .unwrap_or_else(|| format!("{:.6}", self.connect_timeout).into_bytes()),
            )
        };
        Some(pool::Key {
            endpoint: self.endpoint.clone(),
            id,
            auth: self.auth.clone(),
        })
    }

    fn open(&self, vm: &mut Vm, database: i64) -> Result<Connection> {
        use super::pcre::ini_long;
        let key = self.pool_key(vm);
        let mut connection = None;
        if let Some(key) = &key {
            if vm.sandbox.is_some() && !crate::sandbox::check_net(vm, &key.endpoint.host) {
                return Err("Permission denied".into());
            }
            let detect_dirty = ini_long(vm, b"redis.pconnect.pool_detect_dirty", 0) > 0;
            let poll_ms = ini_long(vm, b"redis.pconnect.pool_poll_timeout", 0).max(0) as u64;
            let poll_timeout = std::time::Duration::from_millis(poll_ms);
            while let Some(mut idle) = pool::take(key, detect_dirty, poll_timeout) {
                idle.set_timeout(read_timeout(vm, self.read_timeout));
                let live = idle.alive()
                    && (!vm.ini_on(b"redis.pconnect.echo_check_liveness") || {
                        let challenge = getrandom::u64().unwrap_or_default().to_string();
                        match idle.request(redis::cmd("ECHO").arg(&challenge)) {
                            Ok(Value::BulkString(response)) => response == challenge.as_bytes(),
                            Ok(Value::ServerError(error)) if self.sentinel => {
                                // Sentinel has no ECHO command. Its error echoes the challenge.
                                error.code() == "ERR"
                                    && error.details().is_some_and(|message| {
                                        message.starts_with("unknown command")
                                            && message.contains(&challenge)
                                    })
                            }
                            _ => false,
                        }
                    });
                if live {
                    connection = Some(idle);
                    break;
                }
            }
        }

        let mut connection = match connection {
            Some(connection) => connection,
            None => {
                let lease = if let Some(key) = key {
                    let limit = if vm.ini_on(b"redis.pconnect.pooling_enabled") {
                        ini_long(vm, b"redis.pconnect.connection_limit", 0).max(0) as usize
                    } else {
                        0
                    };
                    Some(pool::Lease::acquire(key, limit)?)
                } else {
                    None
                };
                let mut connection = Connection::open(
                    vm,
                    &self.endpoint,
                    self.connect_timeout,
                    self.read_timeout,
                    &self.context,
                )?;
                if !self.auth.is_empty() {
                    require_ok(connection.request(redis::cmd("AUTH").arg(&self.auth))?)?;
                }
                connection.lease = lease;
                connection
            }
        };
        if database != 0 {
            require_ok(connection.request(redis::cmd("SELECT").arg(database))?)?;
        }
        connection.clear_counts();
        Ok(connection)
    }
}

fn read_timeout(vm: &Vm, seconds: f64) -> Option<std::time::Duration> {
    timeout(seconds)
        .or_else(|| timeout(super::pcre::ini_long(vm, b"default_socket_timeout", 60) as f64))
}

fn require_ok(value: Value) -> Result<()> {
    match value {
        Value::Okay => Ok(()),
        Value::ServerError(error) => Err(server_error(&error)),
        _ => Err("Unexpected Redis reply".into()),
    }
}

fn server_error(error: &redis::ServerError) -> String {
    match error.details() {
        Some(details) => format!("{} {details}", error.code()),
        None => error.code().to_owned(),
    }
}

enum QueuedReply {
    Command(commands::Reply),
    Control,
    Transaction(Vec<commands::Reply>),
}

#[derive(Default)]
struct Client {
    options: Options,
    cluster: Option<cluster::Cluster>,
    settings: Settings,
    configured: bool,
    connection: Option<Connection>,
    mode: i64,
    replies: Vec<commands::Reply>,
    pipeline: Vec<u8>,
    pipeline_replies: Vec<QueuedReply>,
    pipeline_transaction: Option<Vec<commands::Reply>>,
    database: i64,
    watched: bool,
    needs_auth: bool,
    subscriptions: pubsub::Subscriptions,
    last_error: Option<String>,
    hello: HashMap<Vec<u8>, Vec<u8>>,
}

impl Client {
    fn reset_flow(&mut self) {
        self.mode = ATOMIC;
        self.replies.clear();
        self.pipeline.clear();
        self.pipeline_replies.clear();
        self.pipeline_transaction = None;
        self.watched = false;
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if self.mode == ATOMIC
            && !self.watched
            && !self.subscriptions.active()
            && self.database == 0
            && let Some(connection) = self.connection.take()
        {
            pool::put(connection);
        }
    }
}

impl NativeData for Client {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        self.subscriptions.trace(visit);
        if let Some(cluster) = &self.cluster {
            cluster.trace(visit);
        }
        if let Some(context) = &self.settings.context {
            visit(context);
        }
    }
}

fn create(_vm: &mut Vm, _class: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::<Client>::default())
}

fn named_ini(vm: &mut Vm, directive: &[u8], name: &[u8]) -> Option<Zval> {
    let raw = vm.ini.get(directive)?.clone();
    let mut values = ZArray::new();
    super::string::parse_str_into(vm, &raw, &mut values);
    values.query_str(name, Zval::deref)
}

fn client(vm: &Vm) -> ZObj {
    vm.this().expect("Redis instance method")
}

fn with_client<R>(object: &ZObj, update: impl FnOnce(&mut Client) -> R) -> R {
    object
        .native::<Client, _>(update)
        .expect("Redis native payload")
}

fn context(vm: &mut Vm, options: Option<Zval>) -> Option<Zval> {
    let options = options?;
    let options = options.as_arr()?.query_str(b"stream", Zval::deref)?;
    ssl_context(vm, options)
}

fn ssl_context(vm: &mut Vm, options: Zval) -> Option<Zval> {
    let ssl = options.as_arr()?.clone();
    let mut options = ZArray::new();
    options.set(Key::from("ssl"), Zval::Arr(ssl));
    Some(make_resource(
        vm,
        ResourceKind::Context(ContextData {
            options,
            params: ZArray::new(),
            progress: 0,
            progress_max: 0,
            progress_on: false,
        }),
    ))
}

fn auth_parts(vm: &Vm, value: &Zval) -> Vec<Vec<u8>> {
    if value.is_null() {
        return Vec::new();
    }
    if let Some(values) = value.as_arr() {
        if let Some(password) = values.query_str(b"pass", Zval::deref) {
            return values
                .query_str(b"user", Zval::deref)
                .into_iter()
                .chain([password])
                .map(|value| vm.zval_to_bytes_silent(&value))
                .collect();
        }
        return values
            .iter()
            .map(|(_, value)| vm.zval_to_bytes_silent(&value.deref()))
            .collect();
    }
    vec![vm.zval_to_bytes_silent(value)]
}

fn connect_settings(vm: &mut Vm, object: &ZObj, settings: Settings, retry_interval: i64) -> Zval {
    match settings.open(vm, 0) {
        Ok(connection) => {
            connection.set_keepalive(false);
            with_client(object, |client| {
                client.connection = Some(connection);
                client.needs_auth = false;
                client.settings = settings;
                client.configured = true;
                client.database = 0;
                client.hello.clear();
                client.options.backoff_base = retry_interval;
                client.options.backoff_cap = retry_interval;
                client.options.backoff_algorithm = 0;
                client.reset_flow();
            });
            Zval::Bool(true)
        }
        Err(message) => {
            with_client(object, |client| {
                client.connection = None;
                client.settings = settings;
                client.last_error = Some(message.clone());
                client.reset_flow();
            });
            if vm.exception.is_none() {
                vm.throw_error("RedisException", message);
            }
            FALSE
        }
    }
}

fn construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    configure(vm, args, 6379, false)
}

fn configure(vm: &mut Vm, args: &mut CallArgs, default_port: u16, sentinel: bool) -> Zval {
    let input = arg(args, 0);
    let Some(input) = input.as_arr() else {
        return Zval::Null;
    };
    let mut normalized = ZArray::new();
    for (name, value) in input.iter() {
        if let Key::Str(name) = &*name {
            normalized.set(Key::from_zstr(&name.to_ascii_lowercase()), value.deref());
        }
    }
    let mut settings = Settings::new(b"127.0.0.1".to_vec(), default_port);
    settings.sentinel = sentinel;
    let mut host = settings.host.clone();
    let mut port = default_port;
    let mut database = 0;
    let mut options = Options::default();
    for (name, value) in normalized.iter() {
        let Key::Str(name) = &*name else { continue };
        let invalid = match (name.as_bytes(), value.deref()) {
            (b"host", Zval::Str(value)) => {
                host = value.to_vec();
                None
            }
            (b"host", _) => Some("Invalid host"),
            (b"port", Zval::Long(value)) => {
                port = value as u16;
                None
            }
            (b"port", _) => Some("Invalid port"),
            (b"connecttimeout", value @ (Zval::Long(_) | Zval::Double(_))) => {
                settings.connect_timeout = to_double(&value);
                None
            }
            (b"connecttimeout", _) => Some("Invalid connect timeout"),
            (b"readtimeout", value @ (Zval::Long(_) | Zval::Double(_))) => {
                settings.read_timeout = to_double(&value);
                None
            }
            (b"readtimeout", _) => Some("Invalid read timeout"),
            (b"persistent", Zval::Str(value)) => {
                settings.id = Some(value.to_vec());
                settings.persistent = true;
                None
            }
            (b"persistent", value) => {
                settings.persistent = truthy(&value);
                None
            }
            (b"maxretries", Zval::Long(value)) if value >= 0 => {
                options.retries = Some(value);
                None
            }
            (b"maxretries", _) => Some("Max retries must be a non-negative integer"),
            (b"ssl", value @ Zval::Arr(_)) => {
                settings.context = ssl_context(vm, value);
                None
            }
            (b"ssl", _) => Some("Invalid SSL context options"),
            (b"auth", value @ (Zval::Str(_) | Zval::Arr(_))) => {
                settings.auth = auth_parts(vm, &value);
                None
            }
            (b"auth", _) => Some("Invalid auth credentials"),
            (b"database", Zval::Long(value)) if (0..=i32::MAX as i64).contains(&value) => {
                database = value;
                None
            }
            (b"database", _) => Some("Invalid database number"),
            (b"retryinterval", Zval::Long(_) | Zval::Double(_)) => None,
            (b"retryinterval", _) => Some("Invalid retry interval"),
            (b"backoff", Zval::Arr(backoff)) => (!configure_backoff(vm, &backoff, &mut options))
                .then_some("Invalid backoff options"),
            (b"backoff", _) => Some("Invalid backoff options"),
            _ => {
                vm.warn(format!("Skip unknown option '{}'", name.to_string_lossy()));
                None
            }
        };
        if let Some(message) = invalid {
            vm.throw_error("ValueError", message);
            return Zval::Null;
        }
    }
    settings.endpoint = Endpoint::new(&host, port);
    settings.host = host;
    let object = client(vm);
    with_client(&object, |client| {
        client.settings = settings;
        client.database = database;
        client.options = options;
        client.configured = true;
    });
    Zval::Null
}

fn configure_backoff(
    vm: &mut Vm,
    backoff: &crate::array::ArrayHandle,
    options: &mut Options,
) -> bool {
    for (name, value) in backoff.iter() {
        let Key::Str(name) = &*name else { continue };
        let value = to_long(&value.deref());
        match name.as_bytes().to_ascii_lowercase().as_slice() {
            b"algorithm" if (0..=6).contains(&value) => options.backoff_algorithm = value,
            b"base" if value >= 0 => options.backoff_base = value,
            b"cap" if value >= 0 => options.backoff_cap = value,
            b"algorithm" | b"base" | b"cap" => return false,
            _ => vm.warn(format!(
                "Redis::__construct(): Skip unknown backoff option '{}'",
                name.to_string_lossy()
            )),
        }
    }
    true
}

fn connect(vm: &mut Vm, args: &mut CallArgs, persistent: bool) -> Zval {
    let host = vm.zval_to_bytes_silent(&arg(args, 0));
    let port = if has_arg(args, 1) {
        to_long(&arg(args, 1))
    } else {
        6379
    };
    let mut settings = Settings::new(host, if port < 0 { 6379 } else { port as u16 });
    settings.connect_timeout = to_double(&arg(args, 2));
    settings.read_timeout = to_double(&arg(args, 5));
    let retry_interval = to_long(&arg(args, 4));
    if !(0..=i32::MAX as i64).contains(&retry_interval) {
        vm.throw_error("ValueError", "Invalid retry interval");
        return FALSE;
    }
    for (index, seconds) in [(3, settings.connect_timeout), (6, settings.read_timeout)] {
        if seconds < 0.0 || !seconds.is_finite() || seconds >= i32::MAX as f64 {
            vm.arg_value_error(
                index,
                "must be greater than or equal to 0 and less than 2147483647",
            );
            return FALSE;
        }
    }
    settings.persistent = persistent;
    if persistent && let Zval::Str(id) = arg(args, 3) {
        settings.id = Some(id.to_vec());
    }
    let context_arg = arg(args, 6);
    settings.auth = context_arg
        .as_arr()
        .and_then(|options| options.query_str(b"auth", Zval::deref))
        .map_or_else(Vec::new, |auth| auth_parts(vm, &auth));
    settings.context = context(vm, Some(context_arg));
    connect_settings(vm, &client(vm), settings, retry_interval)
}

fn ensure_connection(vm: &mut Vm, object: &ZObj) -> bool {
    let Some((settings, db, reconnect)) = with_client(object, |client| {
        if client.connection.as_ref().is_some_and(Connection::alive) {
            return None;
        }
        let reconnect = client
            .connection
            .as_ref()
            .map(|_| client.mode == MULTI || client.watched || client.subscriptions.active());
        Some((client.settings.clone(), client.database, reconnect))
    }) else {
        let auth: Result<()> = with_client(object, |client| {
            if !client.needs_auth {
                return Ok(());
            }
            let result = client
                .connection
                .as_mut()
                .unwrap()
                .request(redis::cmd("AUTH").arg(&client.settings.auth))
                .and_then(require_ok);
            client.needs_auth = result.is_err();
            result
        });
        return match auth {
            Ok(()) => true,
            Err(error) => {
                with_client(object, |client| client.last_error = Some(error.clone()));
                vm.throw_error(
                    "RedisException",
                    format!("Could not authenticate '{error}'"),
                );
                false
            }
        };
    };
    if let Some(in_transaction) = reconnect {
        return reconnect_before_write(vm, object, &settings, db, in_transaction);
    }
    match settings.open(vm, db) {
        Ok(connection) => {
            with_client(object, |c| {
                if c.options.keepalive != 0 {
                    connection.set_keepalive(true);
                }
                c.connection = Some(connection);
                c.needs_auth = false;
                c.configured = true;
            });
            true
        }
        Err(message) => {
            with_client(object, |c| c.last_error = Some(message));
            if vm.exception.is_none() {
                let host = String::from_utf8_lossy(&settings.host);
                vm.throw_error(
                    "RedisException",
                    format!("Redis server {host}:{} went away", settings.endpoint.port),
                );
            }
            false
        }
    }
}

fn reconnect_before_write(
    vm: &mut Vm,
    object: &ZObj,
    settings: &Settings,
    database: i64,
    in_transaction: bool,
) -> bool {
    let options = with_client(object, |client| {
        client.connection = None;
        client.options.clone()
    });
    if !in_transaction {
        let mut previous = 0;
        for attempt in 0..options.retries.unwrap_or(10) {
            let delay = options.reconnect_delay(vm, attempt, &mut previous);
            if delay != 0 {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            if let Ok(connection) = settings.open(vm, database) {
                if options.keepalive != 0 {
                    connection.set_keepalive(true);
                }
                with_client(object, |client| {
                    client.connection = Some(connection);
                    client.needs_auth = false;
                });
                return true;
            }
            if vm.exception.is_some() {
                break;
            }
        }
    }
    with_client(object, |client| {
        client.subscriptions = pubsub::Subscriptions::default();
        client.reset_flow();
    });
    if vm.exception.is_none() {
        let message = if in_transaction {
            "Connection lost and socket is in MULTI/watching mode"
        } else {
            "Connection lost"
        };
        vm.throw_error("RedisException", message);
    }
    false
}

fn connection_failed(vm: &mut Vm, object: &ZObj) -> Zval {
    with_client(object, |client| {
        client.connection = None;
        client.subscriptions = pubsub::Subscriptions::default();
        client.reset_flow();
    });
    if vm.exception.is_none() {
        vm.throw_error("RedisException", "read error on connection");
    }
    FALSE
}

fn disconnected(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let object = client(vm);
    with_client(&object, |client| {
        let had_connection = client.connection.take().is_some();
        client.subscriptions = pubsub::Subscriptions::default();
        client.reset_flow();
        Zval::Bool(had_connection)
    })
}

fn destruct(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Null
}

fn property(vm: &mut Vm, property: &str) -> Zval {
    with_client(&client(vm), |client| {
        let settings = &client.settings;
        match property {
            "isConnected" => return Zval::Bool(client.connection.is_some()),
            "getLastError" => return client.last_error.clone().map_or(Zval::Null, Zval::from),
            "clearLastError" => {
                client.last_error = None;
                return Zval::Bool(true);
            }
            "getMode" => {
                return Zval::Long(client.cluster.as_ref().map_or(client.mode, cluster::mode));
            }
            "getTransferredBytes" => {
                let (sent, received) = if let Some(cluster) = &client.cluster {
                    let (sent, received) = cluster.counts();
                    let (tx, rx) = client
                        .connection
                        .as_ref()
                        .map_or((0, 0), Connection::counts);
                    (sent + tx, received + rx)
                } else {
                    client
                        .connection
                        .as_ref()
                        .map_or((0, 0), Connection::counts)
                };
                return list(vec![Zval::Long(sent as i64), Zval::Long(received as i64)]);
            }
            "clearTransferredBytes" => {
                if let Some(connection) = &mut client.connection {
                    connection.clear_counts();
                }
                if let Some(cluster) = &mut client.cluster {
                    cluster.clear_counts();
                }
                return Zval::Null;
            }
            _ => {}
        }
        if !client.configured {
            return FALSE;
        }
        match property {
            "getHost" => Zval::from(settings.host.as_slice()),
            "getPort" => Zval::Long(if settings.endpoint.unix {
                -1
            } else {
                i64::from(settings.endpoint.port)
            }),
            "getDBNum" => Zval::Long(client.database),
            "getTimeout" => Zval::Double(settings.connect_timeout),
            "getReadTimeout" => Zval::Double(settings.read_timeout),
            "getPersistentID" => settings.id.clone().map_or(Zval::Null, Zval::from),
            "getAuth" => match settings.auth.as_slice() {
                [] => Zval::Null,
                [password] => Zval::from(password.as_slice()),
                items => list(
                    items
                        .iter()
                        .map(|item| Zval::from(item.as_slice()))
                        .collect(),
                ),
            },
            _ => unreachable!(),
        }
    })
}

fn get_option(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    with_client(&client(vm), |client| {
        let options = &client.options;
        match to_long(&arg(args, 0)) {
            1 => Zval::Long(options.serializer),
            2 if options.prefix.is_empty() => Zval::Null,
            2 => Zval::from(options.prefix.as_slice()),
            3 => Zval::Double(
                client
                    .cluster
                    .as_ref()
                    .map_or(client.settings.read_timeout, cluster::Cluster::read_timeout),
            ),
            4 => Zval::Long(i64::from(options.scan_retry) | (i64::from(options.scan_prefix) << 1)),
            5 => client
                .cluster
                .as_ref()
                .map_or(FALSE, |cluster| Zval::Long(cluster.failover)),
            6 => Zval::Long(options.keepalive),
            7 => Zval::Long(options.compression),
            8 => Zval::Bool(options.reply_literal),
            9 => Zval::Long(options.compression_level),
            10 => Zval::Bool(options.null_multibulk),
            11 => Zval::Long(options.retries.unwrap_or(10)),
            12 => Zval::Long(options.backoff_algorithm),
            13 => Zval::Long(options.backoff_base),
            14 => Zval::Long(options.backoff_cap),
            15 => Zval::Bool(options.pack_ignore_numbers),
            _ => FALSE,
        }
    })
}

fn set_option(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let option = to_long(&arg(args, 0));
    let value = arg(args, 1);
    let prefix = if option == 2 {
        let Some(prefix) = vm.to_zstr(&value) else {
            return FALSE;
        };
        prefix.to_vec()
    } else {
        Vec::new()
    };
    let duration = read_timeout(vm, to_double(&value));
    with_client(&client(vm), |client| {
        let int = to_long(&value);
        let options = &mut client.options;
        match option {
            1 if matches!(int, 0 | SERIALIZER_PHP | SERIALIZER_JSON)
                || cfg!(feature = "ext-redis-igbinary") && int == SERIALIZER_IGBINARY
                || cfg!(feature = "ext-redis-msgpack") && int == SERIALIZER_MSGPACK =>
            {
                options.serializer = int;
            }
            2 => options.prefix = prefix,
            3 if to_double(&value) >= 0.0 => {
                client.settings.read_timeout = to_double(&value);
                if let Some(cluster) = &mut client.cluster {
                    cluster.set_read_timeout(client.settings.read_timeout, duration);
                }
                if let Some(connection) = &mut client.connection {
                    connection.set_timeout(duration);
                }
            }
            4 => match int {
                0 | 1 => options.scan_retry = int == 1,
                2 | 3 => options.scan_prefix = int == 2,
                _ => return FALSE,
            },
            5 if (0..=3).contains(&int) => {
                let Some(cluster) = &mut client.cluster else {
                    return FALSE;
                };
                cluster.failover = int;
            }
            6 if !client.settings.endpoint.unix => {
                let enabled = int > 0;
                if let Some(connection) = &client.connection {
                    if !connection.set_keepalive(enabled) {
                        return FALSE;
                    }
                    options.keepalive = i64::from(enabled);
                }
            }
            7 if compression::supported(int) => options.compression = int,
            8 => options.reply_literal = truthy(&value),
            9 => options.compression_level = int,
            10 => options.null_multibulk = truthy(&value),
            11 if int >= 0 => options.retries = Some(int),
            12 if (0..=6).contains(&int) => options.backoff_algorithm = int,
            13 if int >= 0 => options.backoff_base = int,
            14 if int >= 0 => options.backoff_cap = int,
            15 => options.pack_ignore_numbers = truthy(&value),
            _ => return FALSE,
        }
        Zval::Bool(true)
    })
}

fn codec(vm: &mut Vm, args: &mut CallArgs, method: &str) -> Zval {
    let options = with_client(&client(vm), |client| client.options.clone());
    let value = arg(args, 0);
    match method {
        "_prefix" => Zval::from(options.key(&vm.zval_to_bytes_silent(&value))),
        "_compress" => {
            let bytes = vm.zval_to_bytes_silent(&value);
            Zval::from(
                compression::compress(options.compression, options.compression_level, &bytes)
                    .unwrap_or(bytes),
            )
        }
        "_uncompress" if options.compression == 0 => value,
        "_uncompress" => {
            let bytes = vm.zval_to_bytes_silent(&value);
            if bytes.is_empty() {
                return value;
            }
            compression::decompress(options.compression, &bytes).map_or_else(
                || {
                    vm.throw_error(
                        "RedisException",
                        "Invalid compressed data or uncompression error",
                    );
                    FALSE
                },
                Zval::from,
            )
        }
        "_serialize" => options.serialize(vm, &value).map_or(FALSE, Zval::from),
        "_pack" => options.pack(vm, &value).map_or(FALSE, Zval::from),
        "_unserialize" => {
            let bytes = vm.zval_to_bytes_silent(&value);
            options.unserialize(vm, &bytes).unwrap_or_else(|| {
                if vm.exception.is_none() {
                    vm.throw_error(
                        "RedisException",
                        "Invalid serialized data, or unserialization error",
                    );
                }
                FALSE
            })
        }
        "_unpack" => options.unpack(vm, vm.zval_to_bytes_silent(&value)),
        _ => unreachable!(),
    }
}

fn request(vm: &mut Vm, object: &ZObj, command: Cmd, decode: commands::Reply) -> Zval {
    if with_client(object, |client| client.cluster.is_some()) {
        return cluster::query_php(vm, object, command, decode);
    }
    if !ensure_connection(vm, object) {
        return FALSE;
    }
    let response: Result<_> = with_client(object, |client| {
        if client.mode == PIPELINE {
            client
                .pipeline
                .extend_from_slice(&command.get_packed_command());
            if let Some(transaction) = &mut client.pipeline_transaction {
                transaction.push(decode);
                client.pipeline_replies.push(QueuedReply::Control);
            } else {
                client.pipeline_replies.push(QueuedReply::Command(decode));
            }
            return Ok(None);
        }
        let response = client.connection.as_mut().unwrap().request(&command)?;
        if client.mode == MULTI
            && matches!(&response, Value::SimpleString(value) if value.as_str() == "QUEUED")
        {
            client.replies.push(decode);
            return Ok(None);
        }
        Ok(Some((decode, response)))
    });
    match response {
        Ok(Some((decode, response))) => decode_reply(vm, object, decode, response),
        Ok(None) => Zval::from(object.clone()),
        Err(_) => connection_failed(vm, object),
    }
}

fn decode_reply(vm: &mut Vm, object: &ZObj, reply: commands::Reply, value: Value) -> Zval {
    let options = with_client(object, |client| client.options.clone());
    match value {
        Value::ServerError(error) => {
            let message = server_error(&error);
            let standalone = with_client(object, |client| {
                client.last_error = Some(message.clone());
                client.cluster.is_none()
            });
            if standalone
                && (matches!(error.code(), "NOAUTH" | "NOPERM" | "WRONGPASS")
                    || message.starts_with("ERR AUTH"))
            {
                vm.throw_error("RedisException", message);
            }
            if matches!(reply, commands::Reply::DataWithMetadata) {
                reply.decode(vm, &options, Value::Nil)
            } else {
                FALSE
            }
        }
        value => {
            if matches!(value, Value::Okay) {
                with_client(object, |client| match &reply {
                    commands::Reply::Select(db) => client.database = *db,
                    commands::Reply::Watch(watched) => client.watched = *watched,
                    _ => {}
                });
            }
            reply.decode(vm, &options, value)
        }
    }
}

fn begin(vm: &mut Vm, requested_mode: i64) -> Zval {
    let object = client(vm);
    let current_mode = with_client(&object, |client| client.mode);
    if current_mode == requested_mode {
        return Zval::from(object);
    }
    if current_mode == PIPELINE && requested_mode == MULTI {
        with_client(&object, |client| {
            if client.pipeline_transaction.is_none() {
                client.pipeline_transaction = Some(Vec::new());
                client
                    .pipeline
                    .extend_from_slice(&redis::cmd("MULTI").get_packed_command());
                client.pipeline_replies.push(QueuedReply::Control);
            }
        });
        return Zval::from(object);
    }
    if current_mode != ATOMIC || !matches!(requested_mode, MULTI | PIPELINE) {
        return FALSE;
    }
    if !ensure_connection(vm, &object) {
        return FALSE;
    }
    if requested_mode == MULTI {
        let result = request(vm, &object, redis::cmd("MULTI"), commands::Reply::Status);
        if !truthy(&result) {
            return FALSE;
        }
    }
    with_client(&object, |client| client.mode = requested_mode);
    Zval::from(object)
}

fn discard(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let object = client(vm);
    let mode = with_client(&object, |client| {
        let mode = client.mode;
        client.reset_flow();
        mode
    });
    match mode {
        MULTI => request(vm, &object, redis::cmd("DISCARD"), commands::Reply::Status),
        PIPELINE => Zval::Bool(true),
        _ => FALSE,
    }
}

fn exec(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let object = client(vm);
    if with_client(&object, |client| {
        if let Some(replies) = client.pipeline_transaction.take() {
            client
                .pipeline
                .extend_from_slice(&redis::cmd("EXEC").get_packed_command());
            client
                .pipeline_replies
                .push(QueuedReply::Transaction(replies));
            true
        } else {
            false
        }
    }) {
        return Zval::from(object);
    }

    if with_client(&object, |client| {
        client.mode != ATOMIC && client.connection.is_some()
    }) && !ensure_connection(vm, &object)
    {
        return FALSE;
    }

    let result: Result<_> = with_client(&object, |client| {
        let replies = std::mem::take(&mut client.replies);
        let payload = std::mem::take(&mut client.pipeline);
        let pipeline_replies = std::mem::take(&mut client.pipeline_replies);
        let mode = client.mode;
        client.reset_flow();
        let Some(connection) = &mut client.connection else {
            return Ok(None);
        };
        let replies = match mode {
            MULTI => vec![(
                QueuedReply::Transaction(replies),
                connection.request(&redis::cmd("EXEC"))?,
            )],
            PIPELINE => {
                if !payload.is_empty() {
                    connection.send(&payload)?;
                }
                pipeline_replies
                    .into_iter()
                    .map(|reply| connection.receive().map(|value| (reply, value)))
                    .collect::<Result<_>>()?
            }
            _ => return Ok(None),
        };
        Ok(Some((mode, replies)))
    });
    let (mode, replies) = match result {
        Ok(Some(result)) => result,
        Ok(None) => return FALSE,
        Err(_) => return connection_failed(vm, &object),
    };
    let mut result = Vec::new();
    for (reply, value) in replies {
        match reply {
            QueuedReply::Control => {
                if let Value::ServerError(error) = value {
                    with_client(&object, |client| {
                        client.last_error = Some(server_error(&error))
                    });
                }
            }
            QueuedReply::Command(reply) => result.push(decode_reply(vm, &object, reply, value)),
            QueuedReply::Transaction(replies) => {
                let transaction = decode_transaction(vm, &object, replies, value);
                if mode == MULTI {
                    return transaction;
                }
                result.push(transaction);
            }
        }
    }
    list(result)
}

fn decode_transaction(
    vm: &mut Vm,
    object: &ZObj,
    replies: Vec<commands::Reply>,
    value: Value,
) -> Zval {
    match value {
        Value::Array(values) if replies.len() == values.len() => list(
            replies
                .into_iter()
                .zip(values)
                .map(|(reply, value)| decode_reply(vm, object, reply, value))
                .collect(),
        ),
        Value::ServerError(error) => {
            with_client(object, |client| {
                client.last_error = Some(server_error(&error))
            });
            FALSE
        }
        _ => FALSE,
    }
}
