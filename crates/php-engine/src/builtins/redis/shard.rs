//! RedisArray owns one Redis object per shard and forwards normal PHP calls.

use md5::{Digest, Md5};

use crate::extension::{ClassDefinition, NativeClassHandlers};

use super::*;

mod migration;

const INDEX: &str = "__phpredis_array_index__";

#[derive(Clone, Default)]
struct Shards {
    hosts: Vec<Vec<u8>>,
    nodes: Vec<ZObj>,
    continuum: Vec<(u32, usize)>,
    extract: Option<Zval>,
    distribute: Option<Zval>,
    algorithm: Option<Zval>,
    transaction: Option<ZObj>,
    previous: Option<Box<Shards>>,
    index: bool,
    autorehash: bool,
}

impl NativeData for Shards {
    fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        for node in self.nodes.iter().chain(self.transaction.iter()) {
            visit(&Zval::from(node.clone()));
        }
        for callback in self
            .extract
            .iter()
            .chain(self.distribute.iter())
            .chain(self.algorithm.iter())
        {
            visit(callback);
        }
        if let Some(previous) = &self.previous {
            previous.trace(visit);
        }
    }
}

impl Shards {
    fn target(&self, vm: &mut Vm, key: &[u8]) -> Option<usize> {
        if self.nodes.is_empty() {
            return None;
        }
        let extracted = if let Some(extractor) = &self.extract {
            let Zval::Str(value) = vm.call_value(extractor, vec![Zval::from(key)])? else {
                return None;
            };
            value.to_vec()
        } else {
            let tag = key.iter().position(|&byte| byte == b'{').and_then(|start| {
                let rest = &key[start + 1..];
                let end = rest.iter().position(|&byte| byte == b'}')?;
                Some(&rest[..end])
            });
            tag.unwrap_or(key).to_vec()
        };
        if let Some(callback) = &self.distribute {
            let Zval::Long(index) = vm.call_value(callback, vec![Zval::from(key)])? else {
                return None;
            };
            let index = usize::try_from(index).ok()?;
            return (index < self.nodes.len()).then_some(index);
        }

        let digest = self.algorithm.as_ref().and_then(|algorithm| {
            vm.call_value(
                &Zval::from("hash"),
                vec![
                    algorithm.clone(),
                    Zval::from(extracted.as_slice()),
                    Zval::Bool(true),
                ],
            )
            .and_then(|value| value.as_zstr().map(|bytes| bytes.to_vec()))
        });
        let hash = if let Some(digest) = digest {
            let mut bytes = [u8::MAX; 8];
            let len = digest.len().min(bytes.len());
            bytes[..len].copy_from_slice(&digest[..len]);
            u64::from_ne_bytes(bytes) % u64::from(u32::MAX)
        } else {
            u64::from(!crc32fast::hash(&extracted))
        };
        if self.continuum.is_empty() {
            Some(
                (((hash ^ u64::from(u32::MAX)) * self.nodes.len() as u64) / u64::from(u32::MAX))
                    as usize
                    % self.nodes.len(),
            )
        } else {
            let index = self
                .continuum
                .partition_point(|entry| u64::from(entry.0) < hash);
            Some(self.continuum[index % self.continuum.len()].1)
        }
    }

    fn ring(&mut self) {
        for (index, host) in self.hosts.iter().enumerate() {
            for point in 0..40 {
                let mut data = host.clone();
                data.push(b'-');
                data.extend_from_slice(point.to_string().as_bytes());
                let digest = Md5::digest(data);
                let (points, _) = digest.as_chunks::<4>();
                self.continuum.extend(
                    points
                        .iter()
                        .map(|&bytes| (u32::from_le_bytes(bytes), index)),
                );
            }
        }
        self.continuum.sort_by_key(|entry| entry.0);
    }

    fn node(&self, host: &[u8]) -> Option<ZObj> {
        self.hosts
            .iter()
            .position(|name| name == host)
            .map(|index| self.nodes[index].clone())
    }
}

fn create_shards(_vm: &mut Vm, _class: &Rc<ClassEntry>) -> Extra {
    Extra::Native(Box::<Shards>::default())
}

fn read_shards(object: &ZObj) -> Shards {
    object.native::<Shards, _>(|data| data.clone()).unwrap()
}

fn shard_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let source = arg(args, 0);
    let (host_list, input_options) = if let Zval::Str(name) = &source {
        if !vm
            .ini
            .get(b"redis.arrays.names".as_slice())
            .is_some_and(|names| {
                names
                    .split(|&byte| byte == b',')
                    .any(|candidate| candidate == name.as_bytes())
            })
        {
            return Zval::Null;
        }
        let mut options = ZArray::new();
        for (option, directive) in [
            ("function", "redis.arrays.functions"),
            ("distributor", "redis.arrays.distributor"),
            ("algorithm", "redis.arrays.algorithm"),
            ("index", "redis.arrays.index"),
            ("autorehash", "redis.arrays.autorehash"),
            ("pconnect", "redis.arrays.pconnect"),
            ("previous", "redis.arrays.previous"),
            ("lazy_connect", "redis.arrays.lazyconnect"),
            ("connect_timeout", "redis.arrays.connecttimeout"),
            ("read_timeout", "redis.arrays.readtimeout"),
            ("retry_interval", "redis.arrays.retryinterval"),
            ("consistent", "redis.arrays.consistent"),
            ("auth", "redis.arrays.auth"),
        ] {
            if let Some(value) = named_ini(vm, directive.as_bytes(), name) {
                options.set(Key::from(option), value);
            }
        }
        (
            named_ini(vm, b"redis.arrays.hosts", name).unwrap_or(Zval::Null),
            options.into(),
        )
    } else {
        (source, arg(args, 1))
    };
    let Some(host_list) = host_list.as_arr() else {
        return Zval::Null;
    };
    let get = |key: &[u8]| {
        input_options
            .as_arr()
            .and_then(|options| options.query_str(key, Zval::deref))
            .filter(|value| !value.is_null())
    };
    let Some(mut shards) = build_shards(vm, host_list, &get) else {
        return Zval::Null;
    };
    if let Some(previous) = get(b"previous")
        && let Some(hosts) = previous.as_arr().filter(|hosts| !hosts.is_empty())
    {
        shards.previous = build_shards(vm, hosts, &get).map(Box::new);
        if shards.previous.is_none() {
            return Zval::Null;
        }
    }
    client(vm).native::<Shards, _>(|data| *data = shards);
    Zval::Null
}

fn build_shards(
    vm: &mut Vm,
    hosts: &ZArray,
    get: &impl Fn(&[u8]) -> Option<Zval>,
) -> Option<Shards> {
    let redis_class = vm.find_class_noload(b"Redis")?;
    let mut shards = Shards {
        extract: get(b"function"),
        distribute: get(b"distributor"),
        algorithm: get(b"algorithm"),
        index: get(b"index").is_some_and(|value| truthy(&value)),
        autorehash: get(b"autorehash").is_some_and(|value| truthy(&value)),
        ..Shards::default()
    };
    let retry_interval = get(b"retry_interval").map_or(0, |value| to_long(&value).max(0));
    for (_, value) in hosts.iter() {
        let Zval::Str(host) = value.deref() else {
            return None;
        };
        let (hostname, port) = if host.starts_with(b"/") {
            (host.to_vec(), 0)
        } else {
            let Ok((hostname, port)) = crate::net::parse_host_port(&host, false) else {
                return None;
            };
            if port > i16::MAX as u16 {
                return None;
            }
            (hostname, if port == 0 { 6379 } else { port })
        };
        let mut options = Settings::new(hostname, port);
        options.auth = get(b"auth").map_or_else(Vec::new, |value| auth_parts(vm, &value));
        options.connect_timeout = get(b"connect_timeout").map_or(0.0, |value| to_double(&value));
        options.read_timeout = get(b"read_timeout").map_or(0.0, |value| to_double(&value));
        options.persistent = get(b"pconnect").is_some_and(|value| truthy(&value));
        let mut data = Box::<Client>::default();
        data.settings = options;
        data.configured = true;
        data.options.backoff_base = retry_interval;
        data.options.backoff_cap = retry_interval;
        if !get(b"lazy_connect").is_some_and(|value| truthy(&value)) {
            let Ok(connection) = data.settings.open(vm, 0) else {
                return None;
            };
            data.connection = Some(connection);
        }
        shards.hosts.push(host.to_vec());
        shards.nodes.push(ZObj::new(
            redis_class.clone(),
            Vec::new(),
            Extra::Native(data),
        ));
    }
    if get(b"consistent").is_some_and(|value| truthy(&value)) {
        shards.ring();
    }
    (!shards.nodes.is_empty()).then_some(shards)
}

fn node_call(vm: &mut Vm, node: &ZObj, method: &Zval, args: Vec<Zval>) -> Zval {
    let callback = list(vec![Zval::from(node.clone()), method.clone()]);
    vm.call_value(&callback, args).unwrap_or(FALSE)
}

fn read_command(method: &[u8]) -> bool {
    matches!(
        method,
        b"exists"
            | b"get"
            | b"getbit"
            | b"getrange"
            | b"hexists"
            | b"hget"
            | b"hgetall"
            | b"hkeys"
            | b"hlen"
            | b"hmget"
            | b"hvals"
            | b"lindex"
            | b"llen"
            | b"lrange"
            | b"object"
            | b"scard"
            | b"sdiff"
            | b"sinter"
            | b"sismember"
            | b"smembers"
            | b"srandmember"
            | b"strlen"
            | b"sunion"
            | b"type"
            | b"zcard"
            | b"zcount"
            | b"zrange"
            | b"zrank"
            | b"zrevrange"
            | b"zrevrangebyscore"
            | b"zrevrank"
            | b"zscore"
    )
}

fn missing(value: &Zval, method: &[u8]) -> bool {
    match value {
        Zval::Bool(false) => true,
        Zval::Arr(values) => values.is_empty(),
        Zval::Long(0) => method == b"type",
        _ => false,
    }
}

fn indexed_call(
    vm: &mut Vm,
    node: &ZObj,
    method: &Zval,
    args: Vec<Zval>,
    index_method: &str,
    keys: impl IntoIterator<Item = Zval>,
) -> Zval {
    if !matches!(
        node_call(vm, node, &Zval::from("multi"), Vec::new()),
        Zval::Obj(_)
    ) {
        return FALSE;
    }
    node_call(vm, node, method, args);
    if vm.exception.is_none() {
        let args = std::iter::once(Zval::from(INDEX)).chain(keys).collect();
        node_call(vm, node, &Zval::from(index_method), args);
    }
    if vm.exception.is_some() {
        with_client(node, |client| {
            client.connection = None;
            client.reset_flow();
        });
        return FALSE;
    }
    node_call(vm, node, &Zval::from("exec"), Vec::new())
        .as_arr()
        .and_then(|result| result.query_int(0, Zval::deref))
        .unwrap_or(FALSE)
}

fn forward(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let object = client(vm);
    let shards = read_shards(&object);
    let method = arg(args, 0);
    let values = arg(args, 1);
    let values = values
        .as_arr()
        .unwrap()
        .iter()
        .map(|(_, value)| (*value).clone())
        .collect::<Vec<_>>();
    if values.is_empty() || shards.nodes.is_empty() {
        return FALSE;
    }
    if let Some(node) = &shards.transaction {
        node_call(vm, node, &method, values);
        return Zval::from(object);
    }
    let Some(key) = values.first().and_then(|value| vm.to_zstr(value)) else {
        return FALSE;
    };
    let Some(index) = shards.target(vm, &key) else {
        return FALSE;
    };
    let node = &shards.nodes[index];
    let name = vm.zval_to_bytes_silent(&method).to_ascii_lowercase();
    if !read_command(&name) {
        if shards.index {
            return indexed_call(vm, node, &method, values, "sAdd", [Zval::from(key)]);
        }
        return node_call(vm, node, &method, values);
    }
    let result = node_call(vm, node, &method, values.clone());
    let Some(previous) = &shards.previous else {
        return result;
    };
    if vm.exception.is_some() || !missing(&result, &name) {
        return result;
    }
    let Some(previous_index) = previous.target(vm, &key) else {
        return result;
    };
    let source = &previous.nodes[previous_index];
    let result = node_call(vm, source, &method, values);
    if vm.exception.is_none()
        && shards.autorehash
        && !missing(&result, &name)
        && previous.hosts[previous_index] != shards.hosts[index]
    {
        migration::move_key(vm, source, node, &key);
    }
    result
}

fn shard_property(vm: &mut Vm, args: &mut CallArgs, method: &str) -> Zval {
    let shards = read_shards(&client(vm));
    if shards.nodes.is_empty() {
        return FALSE;
    }
    let value = arg(args, 0);
    match method {
        "_hosts" => list(shards.hosts.into_iter().map(Zval::from).collect()),
        "_target" => {
            let key = vm.zval_to_bytes_silent(&value);
            shards.target(vm, &key).map_or(Zval::Null, |index| {
                Zval::from(shards.hosts[index].as_slice())
            })
        }
        "_instance" => shards
            .node(&vm.zval_to_bytes_silent(&value))
            .map_or(Zval::Null, Zval::from),
        "_function" => shards.extract.unwrap_or(FALSE),
        "_distributor" => shards.distribute.unwrap_or(FALSE),
        "_continuum" => list(
            shards
                .continuum
                .iter()
                .map(|&(value, index)| {
                    let mut entry = ZArray::new();
                    entry.set(Key::from("index"), Zval::Long(index as i64));
                    entry.set(Key::from("value"), Zval::Long(i64::from(value)));
                    entry.into()
                })
                .collect(),
        ),
        _ => unreachable!(),
    }
}

fn broadcast(vm: &mut Vm, args: &mut CallArgs, method: &str) -> Zval {
    let shards = read_shards(&client(vm));
    if shards.nodes.is_empty() {
        return FALSE;
    }
    let method = Zval::from(method);
    let mut result = ZArray::new();
    for (host, node) in shards.hosts.iter().zip(&shards.nodes) {
        let value = node_call(vm, node, &method, args.to_vec());
        if vm.exception.is_some() {
            return FALSE;
        }
        result.set(Key::from_bytes(host), value);
    }
    result.into()
}

fn grouped(vm: &mut Vm, args: &mut CallArgs, method: &str) -> Zval {
    let object = client(vm);
    let shards = read_shards(&object);
    if let Some(node) = &shards.transaction {
        node_call(vm, node, &Zval::from(method), args.to_vec());
        return Zval::from(object);
    }
    if shards.nodes.is_empty() {
        return FALSE;
    }
    let input = arg(args, 0);
    let entries = if let Some(input) = input.as_arr() {
        input
            .iter()
            .map(|(key, value)| ((*key).clone(), value.deref()))
            .collect::<Vec<_>>()
    } else {
        args.iter()
            .enumerate()
            .map(|(index, value)| (Key::Int(index as i64), value.deref()))
            .collect()
    };
    if entries.is_empty() {
        return FALSE;
    }
    let mut groups = vec![Vec::new(); shards.nodes.len()];
    for (index, (key, value)) in entries.iter().enumerate() {
        let key = if method == "mset" {
            key.to_zval()
        } else {
            value.clone()
        };
        let Some(key) = vm.to_zstr(&key) else {
            return FALSE;
        };
        let Some(target) = shards.target(vm, &key) else {
            return FALSE;
        };
        groups[target].push(index);
    }

    let mut total = 0;
    let mut results = vec![FALSE; entries.len()];
    let callback = Zval::from(method);
    for (node, indices) in shards.nodes.iter().zip(groups) {
        if indices.is_empty() {
            continue;
        }
        let mut data = ZArray::new();
        for (rank, &index) in indices.iter().enumerate() {
            let (key, value) = &entries[index];
            data.set(
                if method == "mset" {
                    key.clone()
                } else {
                    Key::Int(rank as i64)
                },
                value.clone(),
            );
        }
        let value = if shards.index && method != "mget" {
            let keys = indices
                .iter()
                .map(|&index| {
                    let (key, value) = &entries[index];
                    if method == "mset" {
                        key.to_zval()
                    } else {
                        value.clone()
                    }
                })
                .collect::<Vec<_>>();
            let index_method = if method == "mset" { "sAdd" } else { "sRem" };
            indexed_call(vm, node, &callback, vec![data.into()], index_method, keys)
        } else {
            node_call(vm, node, &callback, vec![data.into()])
        };
        if vm.exception.is_some() {
            return FALSE;
        }
        match (method, value) {
            ("mget", Zval::Arr(values)) => {
                for (index, (_, value)) in indices.into_iter().zip(values.iter()) {
                    results[index] = value.deref();
                }
            }
            ("mset", Zval::Bool(true)) => {}
            ("del" | "unlink", Zval::Long(count)) => total += count,
            _ => return FALSE,
        }
    }
    match method {
        "mget" => list(results),
        "mset" => Zval::Bool(true),
        _ => Zval::Long(total),
    }
}

fn transaction(vm: &mut Vm, args: &mut CallArgs, method: &str) -> Zval {
    let object = client(vm);
    let shards = read_shards(&object);
    if method == "multi" {
        let host = vm.zval_to_bytes_silent(&arg(args, 0));
        let Some(node) = shards.node(&host) else {
            return FALSE;
        };
        let mode = arg(args, 1);
        let args = if mode.is_null() {
            Vec::new()
        } else {
            vec![mode]
        };
        if matches!(
            node_call(vm, &node, &Zval::from("multi"), args),
            Zval::Obj(_)
        ) {
            object.native::<Shards, _>(|data| data.transaction = Some(node));
            return Zval::from(object);
        }
        return FALSE;
    }
    let Some(node) = shards.transaction else {
        return FALSE;
    };
    if method != "unwatch" {
        object.native::<Shards, _>(|data| data.transaction = None);
    }
    let result = node_call(vm, &node, &Zval::from(method), Vec::new());
    if method == "exec" { result } else { Zval::Null }
}

fn scan_shard(vm: &mut Vm, args: &mut CallArgs, method: &str) -> Zval {
    let shards = read_shards(&client(vm));
    let mut values = args.to_vec();
    let index = usize::from(method == "scan");
    let node = vm.zval_to_bytes_silent(&arg(args, index));
    let node = if method == "scan" {
        values.remove(1);
        shards.node(&node)
    } else {
        shards
            .target(vm, &node)
            .map(|index| shards.nodes[index].clone())
    };
    node.map_or(FALSE, |node| {
        node_call(vm, &node, &Zval::from(method), values)
    })
}

fn rehash(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let shards = read_shards(&client(vm));
    if shards.nodes.is_empty() {
        return FALSE;
    }
    let Some(previous) = &shards.previous else {
        return Zval::Null;
    };
    let callback = arg(args, 0);
    for (host, source) in previous.hosts.iter().zip(&previous.nodes) {
        let (method, pattern) = if shards.index {
            ("sMembers", INDEX)
        } else {
            ("keys", "*")
        };
        let keys = node_call(vm, source, &Zval::from(method), vec![Zval::from(pattern)]);
        let Some(keys) = keys.as_arr().filter(|keys| !keys.is_empty()) else {
            if vm.exception.is_some() {
                break;
            }
            continue;
        };
        if !callback.is_null() {
            vm.call_value(
                &callback,
                vec![Zval::from(host.as_slice()), Zval::Long(keys.len() as i64)],
            );
        }
        for (_, key) in keys.iter() {
            if vm.exception.is_some() {
                break;
            }
            let Some(key) = vm.to_zstr(&key.deref()) else {
                break;
            };
            if let Some(target) = shards.target(vm, &key)
                && &shards.hosts[target] != host
            {
                migration::move_key(vm, source, &shards.nodes[target], &key);
            }
        }
        if vm.exception.is_some() {
            break;
        }
    }
    Zval::Null
}

macro_rules! shard_methods {
    ($($name:literal = $signature:literal => $handler:expr;)*) => {
        static HANDLERS: NativeClassHandlers = NativeClassHandlers {
            create: Some(create_shards),
            ..NativeClassHandlers::new("redisarray", &[$(($name, $handler)),*])
        };
        pub(super) const CLASS: ClassDefinition = ClassDefinition {
            name: "RedisArray",
            declaration: concat!(
                "/** @not-serializable */ class RedisArray {",
                $($signature, " {}",)*
                "}"
            ),
            handlers: &HANDLERS,
            clone: None,
        };
    };
}

shard_methods! {
    "__call" = "public function __call(string $function_name, array $arguments): mixed" => forward;
    "__construct" = "public function __construct(string|array $name_or_hosts, ?array $options = null)" => shard_construct;
    "_continuum" = "public function _continuum(): bool|array" => |vm, args| shard_property(vm, args, "_continuum");
    "_distributor" = "public function _distributor(): bool|callable" => |vm, args| shard_property(vm, args, "_distributor");
    "_function" = "public function _function(): bool|callable" => |vm, args| shard_property(vm, args, "_function");
    "_hosts" = "public function _hosts(): bool|array" => |vm, args| shard_property(vm, args, "_hosts");
    "_instance" = "public function _instance(string $host): bool|null|Redis" => |vm, args| shard_property(vm, args, "_instance");
    "_rehash" = "public function _rehash(?callable $fn = null): bool|null" => rehash;
    "_target" = "public function _target(string $key): bool|string|null" => |vm, args| shard_property(vm, args, "_target");
    "bgsave" = "public function bgsave(): array" => |vm, args| broadcast(vm, args, "bgsave");
    "del" = "public function del(string|array $key, string ...$otherkeys): bool|int" => |vm, args| grouped(vm, args, "del");
    "discard" = "public function discard(): bool|null" => |vm, args| transaction(vm, args, "discard");
    "exec" = "public function exec(): bool|null|array" => |vm, args| transaction(vm, args, "exec");
    "flushall" = "public function flushall(): bool|array" => |vm, args| broadcast(vm, args, "flushAll");
    "flushdb" = "public function flushdb(): bool|array" => |vm, args| broadcast(vm, args, "flushDB");
    "getoption" = "public function getOption(int $opt): bool|array" => |vm, args| broadcast(vm, args, "getOption");
    "hscan" = "public function hscan(string $key, null|int|string &$iterator, ?string $pattern = null, int $count = 0): bool|array" => |vm, args| scan_shard(vm, args, "hscan");
    "info" = "public function info(): bool|array" => |vm, args| broadcast(vm, args, "info");
    "keys" = "public function keys(string $pattern): bool|array" => |vm, args| broadcast(vm, args, "keys");
    "mget" = "public function mget(array $keys): bool|array" => |vm, args| grouped(vm, args, "mget");
    "mset" = "public function mset(array $pairs): bool" => |vm, args| grouped(vm, args, "mset");
    "multi" = "public function multi(string $host, ?int $mode = null): bool|RedisArray" => |vm, args| transaction(vm, args, "multi");
    "ping" = "public function ping(): bool|array" => |vm, args| broadcast(vm, args, "ping");
    "save" = "public function save(): bool|array" => |vm, args| broadcast(vm, args, "save");
    "scan" = "public function scan(null|int|string &$iterator, string $node, ?string $pattern = null, int $count = 0): bool|array" => |vm, args| scan_shard(vm, args, "scan");
    "select" = "public function select(int $index): bool|array" => |vm, args| broadcast(vm, args, "select");
    "setoption" = "public function setOption(int $opt, string $value): bool|array" => |vm, args| broadcast(vm, args, "setOption");
    "sscan" = "public function sscan(string $key, null|int|string &$iterator, ?string $pattern = null, int $count = 0): bool|array" => |vm, args| scan_shard(vm, args, "sscan");
    "unlink" = "public function unlink(string|array $key, string ...$otherkeys): bool|int" => |vm, args| grouped(vm, args, "unlink");
    "unwatch" = "public function unwatch(): bool|null" => |vm, args| transaction(vm, args, "unwatch");
    "zscan" = "public function zscan(string $key, null|int|string &$iterator, ?string $pattern = null, int $count = 0): bool|array" => |vm, args| scan_shard(vm, args, "zscan");
}
