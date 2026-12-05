//! The phpredis "redis" session save handler.

use std::time::Duration;

use crate::zval::ZStr;

use super::*;

struct Server {
    settings: Settings,
    database: i64,
    prefix: Vec<u8>,
    weight: u32,
    client: Client,
}

pub(in crate::builtins) struct SessionData {
    servers: Vec<Server>,
    weight: u32,
    lock: Option<Lock>,
    cluster: Option<cluster::Cluster>,
    compression: i64,
    compression_level: i64,
}

struct Lock {
    server: usize,
    key: Vec<u8>,
    token: Vec<u8>,
}

impl SessionData {
    fn server(&self, sid: &[u8]) -> Option<usize> {
        if sid.is_empty() {
            return None;
        }
        let mut prefix = [0; 4];
        let length = sid.len().min(prefix.len());
        prefix[..length].copy_from_slice(&sid[..length]);
        let mut position = u32::from_ne_bytes(prefix) % self.weight;
        self.servers.iter().position(|server| {
            if position < server.weight {
                return true;
            }
            position -= server.weight;
            false
        })
    }

    fn key(&self, server: usize, sid: &[u8]) -> Vec<u8> {
        let mut key = self.servers[server].prefix.clone();
        key.extend_from_slice(sid);
        key
    }

    fn request(&mut self, vm: &mut Vm, server: usize, command: &Cmd) -> Result<Value> {
        if let Some(cluster) = &mut self.cluster {
            return cluster.query(vm, command);
        }
        let server = &mut self.servers[server];
        if server.client.connection.is_none() {
            let connection = server.settings.open(vm, server.database)?;
            server.client.connection = Some(connection);
            server.client.database = server.database;
        }
        let result = server.client.connection.as_mut().unwrap().request(command);
        if result.is_err() {
            server.client.connection = None;
        }
        result
    }

    fn release_lock(&mut self, vm: &mut Vm) {
        if let Some(lock) = self.lock.take() {
            // Only the holder of this token may remove the lock. Another
            // worker can have acquired it after the original lease expired.
            let command = redis::cmd("EVAL")
                .arg("if redis.call('get',KEYS[1]) == ARGV[1] then return redis.call('del',KEYS[1]) end return 0")
                .arg(1)
                .arg(lock.key)
                .arg(lock.token)
                .clone();
            if !matches!(self.request(vm, lock.server, &command), Ok(Value::Int(_))) {
                vm.warn("Failed to release session lock");
            }
        }
    }

    fn acquire_lock(&mut self, vm: &mut Vm, server: usize, session_key: &[u8]) -> bool {
        if !vm.ini_on(b"redis.session.locking_enabled") {
            return true;
        }
        self.release_lock(vm);
        let mut random = [0; 16];
        if getrandom::fill(&mut random).is_err() {
            return false;
        }
        let token = random.to_vec();
        let mut key = session_key.to_vec();
        key.extend_from_slice(b"_LOCK");
        let expiry = ini_long(vm, b"redis.session.lock_expire", 0);
        let expiry = if expiry > 0 {
            expiry
        } else {
            ini_long(vm, b"max_execution_time", 0)
        };
        let mut command = redis::cmd("SET");
        command.arg(&key).arg(&token).arg("NX");
        if expiry > 0 {
            command.arg("EX").arg(expiry);
        }

        let retries = match ini_long(vm, b"redis.session.lock_retries", 100) {
            0 => 100,
            value => value,
        };
        let wait = match ini_long(vm, b"redis.session.lock_wait_time", 20000) {
            0 => 20000,
            value => value.max(0) as u64,
        };
        let mut attempted = 0;
        loop {
            match self.request(vm, server, &command) {
                Ok(Value::Okay) => {
                    self.lock = Some(Lock { server, key, token });
                    return true;
                }
                Ok(Value::Nil) if retries == -1 || attempted < retries => {
                    attempted += 1;
                    std::thread::sleep(Duration::from_micros(wait));
                }
                _ => return false,
            }
        }
    }
}

fn ini_long(vm: &Vm, name: &[u8], default: i64) -> i64 {
    super::super::pcre::ini_long(vm, name, default)
}

fn parse(vm: &mut Vm, path: &[u8]) -> Option<Server> {
    let (address, query) = path
        .iter()
        .position(|&byte| byte == b'?')
        .map_or((path, &b""[..]), |position| {
            (&path[..position], &path[position + 1..])
        });
    let (host, port) = if address.starts_with(b"unix://") || address.starts_with(b"/") {
        (address.to_vec(), 0)
    } else {
        let (prefix, address) = [b"tcp://" as &[u8], b"tls://", b"ssl://"]
            .into_iter()
            .find_map(|prefix| {
                address
                    .strip_prefix(prefix)
                    .map(|address| (prefix, address))
            })
            .unwrap_or((&[], address));
        let (host, port) = net_host(address)?;
        ([prefix, &host].concat(), port)
    };
    let mut params = ZArray::new();
    super::super::string::parse_str_into(vm, query, &mut params);
    let param = |key: &[u8]| params.query_str(key, Zval::deref);
    let int_param = |key, default| param(key).map_or(default, |value| to_long(&value));
    let float_param = |key, default| param(key).map_or(default, |value| to_double(&value));
    let mut settings = Settings::new(host, port);
    settings.connect_timeout = float_param(b"timeout", 86400.0);
    settings.read_timeout = float_param(b"read_timeout", 0.0);
    settings.persistent = param(b"persistent").is_some_and(|value| truthy(&value));
    settings.id = param(b"persistent_id").map(|value| vm.zval_to_bytes_silent(&value));
    settings.auth = param(b"auth").map_or_else(Vec::new, |value| auth_parts(vm, &value));
    let opts = Some(Zval::from(params.clone()));
    settings.context = context(vm, opts);
    let weight = u32::try_from(int_param(b"weight", 1)).ok()?;
    if settings.connect_timeout <= 0.0 || weight == 0 {
        return None;
    }
    Some(Server {
        settings,
        weight,
        prefix: param(b"prefix").map_or_else(
            || b"PHPREDIS_SESSION:".to_vec(),
            |value| vm.zval_to_bytes_silent(&value),
        ),
        database: int_param(b"database", 0).max(0),
        client: Client::default(),
    })
}

fn net_host(address: &[u8]) -> Option<(Vec<u8>, u16)> {
    if address.is_empty() {
        return None;
    }
    crate::net::parse_host_port(address, false)
        .ok()
        .map(|(host, port)| (host, if port == 0 { 6379 } else { port }))
}

pub(in crate::builtins) fn open(vm: &mut Vm, path: &[u8], clustered: bool) -> Option<SessionData> {
    if clustered {
        return open_cluster(vm, path);
    }
    let mut servers = Vec::new();
    let mut weight = 0u32;
    let mut offset = 0;
    for item in path.split(|byte| byte.is_ascii_whitespace() || *byte == b',') {
        if !item.is_empty() {
            let Some(server) = parse(vm, item) else {
                let rendered = String::from_utf8_lossy(item);
                vm.warn(format!("Failed to parse session.save_path (error at offset {offset}, url was '{rendered}')"));
                return None;
            };
            weight = weight.checked_add(server.weight)?;
            servers.push(server);
        }
        offset += item.len() + 1;
    }
    servers.reverse();
    (weight > 0).then(|| SessionData {
        servers,
        weight,
        lock: None,
        cluster: None,
        compression: session_compression(vm),
        compression_level: ini_long(vm, b"redis.session.compression_level", 3),
    })
}

fn open_cluster(vm: &mut Vm, path: &[u8]) -> Option<SessionData> {
    let mut params = ZArray::new();
    super::super::string::parse_str_into(vm, path, &mut params);
    let seeds = params.query_str(b"seed", Zval::deref)?;
    let seeds = seeds
        .as_arr()?
        .iter()
        .filter_map(|(_, seed)| cluster::endpoint(&vm.zval_to_bytes_silent(&seed.deref()), false))
        .collect::<Vec<_>>();
    if seeds.is_empty() {
        vm.warn("No valid seeds detected");
        return None;
    }
    let option = |key: &[u8]| params.query_str(key, Zval::deref).unwrap_or(Zval::Null);
    let connect_timeout = to_double(&option(b"timeout"));
    let read_timeout = to_double(&option(b"read_timeout"));
    if connect_timeout < 0.0 || read_timeout < 0.0 {
        vm.warn("Can't set negative timeout values in session configuration");
        return None;
    }
    let settings = Settings {
        connect_timeout,
        read_timeout,
        persistent: truthy(&option(b"persistent")),
        auth: auth_parts(vm, &option(b"auth")),
        context: context(vm, Some(params.clone().into())),
        ..Settings::default()
    };
    let prefix = match option(b"prefix") {
        Zval::Str(prefix) => prefix.to_vec(),
        _ => b"PHPREDIS_CLUSTER_SESSION:".to_vec(),
    };
    let cluster = cluster::Cluster::discover(vm, settings.clone(), seeds)?;
    Some(SessionData {
        servers: vec![Server {
            settings,
            database: 0,
            prefix,
            weight: 1,
            client: Client::default(),
        }],
        weight: 1,
        lock: None,
        cluster: Some(cluster),
        compression: session_compression(vm),
        compression_level: ini_long(vm, b"redis.session.compression_level", 3),
    })
}

fn session_compression(vm: &mut Vm) -> i64 {
    let value = vm
        .ini
        .get(b"redis.session.compression".as_slice())
        .cloned()
        .unwrap_or_default();
    let value = value.to_ascii_lowercase();
    for (index, kind) in [b"none" as &[u8], b"lzf", b"zstd", b"lz4"]
        .into_iter()
        .enumerate()
    {
        if value.starts_with(kind) && compression::supported(index as i64) {
            return index as i64;
        }
    }
    if !value.is_empty() {
        vm.notice("redis.session.compression is outside of valid values, disabling");
    }
    0
}

pub(in crate::builtins) fn close(vm: &mut Vm) {
    if let Some(mut data) = vm.ext.session.redis_data.take() {
        data.release_lock(vm);
    }
}

fn with_server<T>(
    vm: &mut Vm,
    sid: &[u8],
    run: impl FnOnce(&mut Vm, &mut SessionData, usize, Vec<u8>) -> Option<T>,
) -> Option<T> {
    let mut data = vm.ext.session.redis_data.take()?;
    let result = data.server(sid).and_then(|server| {
        let key = data.key(server, sid);
        run(vm, &mut data, server, key)
    });
    vm.ext.session.redis_data = Some(data);
    result
}

pub(in crate::builtins) fn read(vm: &mut Vm, sid: &[u8]) -> Option<ZStr> {
    with_server(vm, sid, |vm, data, server, key| {
        if !data.acquire_lock(vm, server, &key) {
            if vm.ini_on(b"redis.session.lock_failure_readonly") {
                vm.warn("Failed to acquire session lock, session will be read only");
            } else {
                vm.warn("Failed to acquire session lock");
                return None;
            }
        }
        let command = if vm.ini_on(b"redis.session.early_refresh") {
            let mut command = redis::cmd("GETEX");
            command
                .arg(key)
                .arg("EX")
                .arg(vm.ext.session.gc_maxlifetime);
            command
        } else {
            let mut command = redis::cmd("GET");
            command.arg(key);
            command
        };
        match data.request(vm, server, &command) {
            Ok(Value::BulkString(value)) => {
                let value = compression::decompress(data.compression, &value).unwrap_or(value);
                Some(ZStr::from(value))
            }
            Ok(Value::Nil) => Some(ZStr::empty()),
            _ => {
                vm.warn("Redis connection not available");
                None
            }
        }
    })
}

pub(in crate::builtins) fn write(vm: &mut Vm, sid: &[u8], value: &[u8]) -> bool {
    with_server(vm, sid, |vm, data, server, key| {
        if vm.ini_on(b"redis.session.locking_enabled") {
            let lock = data.lock.as_ref().filter(|lock| lock.server == server && lock.key.strip_suffix(b"_LOCK") == Some(key.as_slice()));
            let mut held = lock.is_some();
            if ini_long(vm, b"redis.session.lock_expire", 0) > 0
                && let Some(lock) = lock
            {
                let mut command = redis::cmd("GET");
                command.arg(&lock.key);
                let token = lock.token.clone();
                held = matches!(data.request(vm, server, &command), Ok(Value::BulkString(value)) if value == token);
                if !held {
                    vm.warn("Session lock expired");
                }
            }
            if !held {
                vm.warn("Unable to write session: session lock not held");
                return None;
            }
        }
        let compressed = compression::compress(data.compression, data.compression_level, value);
        let command = redis::cmd("SETEX")
            .arg(key)
            .arg(vm.ext.session.gc_maxlifetime)
            .arg(compressed.as_deref().unwrap_or(value))
            .clone();
        matches!(data.request(vm, server, &command), Ok(Value::Okay)).then_some(())
    })
    .is_some()
}

pub(in crate::builtins) fn destroy(vm: &mut Vm, sid: &[u8]) -> bool {
    with_server(vm, sid, |vm, data, server, key| {
        let result = data.request(vm, server, redis::cmd("DEL").arg(key));
        data.release_lock(vm);
        matches!(result, Ok(Value::Int(_))).then_some(())
    })
    .is_some()
}

pub(in crate::builtins) fn exists(vm: &mut Vm, sid: &[u8]) -> bool {
    with_server(vm, sid, |vm, data, server, key| {
        matches!(
            data.request(vm, server, redis::cmd("EXISTS").arg(key)),
            Ok(Value::Int(1))
        )
        .then_some(())
    })
    .is_some()
}

pub(in crate::builtins) fn touch(vm: &mut Vm, sid: &[u8]) -> bool {
    if vm.ini_on(b"redis.session.early_refresh") {
        return true;
    }
    with_server(vm, sid, |vm, data, server, key| {
        let lifetime = vm.ext.session.gc_maxlifetime;
        matches!(
            data.request(vm, server, redis::cmd("EXPIRE").arg(key).arg(lifetime)),
            Ok(Value::Int(_))
        )
        .then_some(())
    })
    .is_some()
}
