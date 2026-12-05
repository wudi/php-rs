//! Cluster slot discovery and routing over the same RESP transport used by Redis.

use std::cell::RefCell;

use redis::Arg;

use super::commands::Reply;
use super::*;

mod transaction;

const SLOT_COUNT: usize = 16_384;
const SLOT_CRC: crc::Crc<u16> = crc::Crc::<u16>::new(&crc::CRC_16_XMODEM);

type SlotCache = HashMap<Vec<Endpoint>, (Endpoint, Vec<Value>)>;

thread_local! {
    static SLOT_CACHE: RefCell<SlotCache> = RefCell::new(HashMap::new());
}

struct Peer {
    endpoint: Endpoint,
    connection: Option<Connection>,
    watching: bool,
    readonly: bool,
    replicas: Vec<usize>,
}

pub(super) struct Cluster {
    settings: Settings,
    slots: Vec<Option<usize>>,
    peers: Vec<Peer>,
    redirect: Option<String>,
    cache_key: Option<Vec<Endpoint>>,
    transaction: Option<transaction::Transaction>,
    pub(super) failover: i64,
}

impl Drop for Cluster {
    fn drop(&mut self) {
        if self.transaction.is_none() {
            for peer in &mut self.peers {
                if !peer.watching
                    && !peer.readonly
                    && let Some(connection) = peer.connection.take()
                {
                    pool::put(connection);
                }
            }
        }
    }
}

pub(super) fn endpoint(seed: &[u8], tls: bool) -> Option<Endpoint> {
    let tls = tls || seed.starts_with(b"tls://") || seed.starts_with(b"ssl://");
    let seed = seed
        .strip_prefix(b"tls://")
        .or_else(|| seed.strip_prefix(b"ssl://"))
        .unwrap_or(seed);
    let (host, port) = crate::net::parse_host_port(seed, true).ok()?;
    let mut endpoint = Endpoint::new(&host, port);
    endpoint.tls = tls;
    Some(endpoint)
}

pub(super) fn slot(key: &[u8]) -> usize {
    let tagged = key.iter().position(|&byte| byte == b'{').and_then(|start| {
        let rest = &key[start + 1..];
        let end = rest.iter().position(|&byte| byte == b'}')?;
        (end > 0).then_some(&rest[..end])
    });
    usize::from(SLOT_CRC.checksum(tagged.unwrap_or(key))) % SLOT_COUNT
}

impl Cluster {
    pub(super) fn counts(&self) -> (usize, usize) {
        self.peers
            .iter()
            .filter_map(|peer| peer.connection.as_ref())
            .map(Connection::counts)
            .fold((0, 0), |(sent, received), (tx, rx)| {
                (sent + tx, received + rx)
            })
    }

    pub(super) fn clear_counts(&mut self) {
        for connection in self
            .peers
            .iter_mut()
            .filter_map(|peer| peer.connection.as_mut())
        {
            connection.clear_counts();
        }
    }

    pub(super) fn read_timeout(&self) -> f64 {
        self.settings.read_timeout
    }

    pub(super) fn set_read_timeout(&mut self, seconds: f64, duration: Option<std::time::Duration>) {
        self.settings.read_timeout = seconds;
        for connection in self
            .peers
            .iter_mut()
            .filter_map(|peer| peer.connection.as_mut())
        {
            connection.set_timeout(duration);
        }
    }

    pub fn trace(&self, visit: &mut dyn FnMut(&Zval)) {
        if let Some(context) = &self.settings.context {
            visit(context);
        }
    }

    fn peer(&mut self, endpoint: Endpoint) -> usize {
        if let Some(index) = self.peers.iter().position(|peer| peer.endpoint == endpoint) {
            return index;
        }
        let index = self.peers.len();
        self.peers.push(Peer {
            endpoint,
            connection: None,
            watching: false,
            readonly: false,
            replicas: Vec::new(),
        });
        index
    }

    fn connect(&mut self, vm: &mut Vm, peer: usize) -> Result<()> {
        let peer = &mut self.peers[peer];
        if peer.connection.is_none() {
            let mut settings = self.settings.clone();
            settings.endpoint = peer.endpoint.clone();
            let connection = settings.open(vm, 0)?;
            peer.connection = Some(connection);
            peer.watching = false;
            peer.readonly = false;
        }
        Ok(())
    }

    fn send(&mut self, vm: &mut Vm, peer: usize, command: &Cmd, asking: bool) -> Result<Value> {
        self.connect(vm, peer)?;
        let peer = &mut self.peers[peer];
        let connection = peer.connection.as_mut().unwrap();
        if asking
            && let Err(error) = connection
                .request(&redis::cmd("ASKING"))
                .and_then(require_ok)
        {
            peer.connection = None;
            return Err(error);
        }
        let reply = connection.request(command);
        if reply.is_err() {
            peer.connection = None;
            peer.watching = false;
        }
        reply
    }

    pub(super) fn discover(vm: &mut Vm, settings: Settings, seeds: Vec<Endpoint>) -> Option<Self> {
        let cache_key = (super::super::pcre::ini_long(vm, b"redis.clusters.cache_slots", 0) == 1)
            .then(|| {
                let mut key = seeds.clone();
                key.sort_by(|a, b| {
                    (&a.host, a.port, a.tls, a.unix).cmp(&(&b.host, b.port, b.tls, b.unix))
                });
                key
            });
        let mut cluster = Self {
            settings,
            slots: vec![None; SLOT_COUNT],
            peers: Vec::new(),
            redirect: None,
            cache_key,
            transaction: None,
            failover: 0,
        };
        if let Some(key) = &cluster.cache_key
            && let Some((seed, entries)) = SLOT_CACHE.with_borrow(|cache| cache.get(key).cloned())
            && cluster.install(&entries, &seed)
        {
            return Some(cluster);
        }
        for seed in seeds {
            let peer = cluster.peer(seed.clone());
            let Ok(Value::Array(entries)) =
                cluster.send(vm, peer, redis::cmd("CLUSTER").arg("SLOTS"), false)
            else {
                continue;
            };
            if cluster.install(&entries, &seed) {
                if let Some(key) = &cluster.cache_key {
                    SLOT_CACHE.with_borrow_mut(|cache| {
                        cache.insert(key.clone(), (seed, entries));
                    });
                }
                return Some(cluster);
            }
        }
        None
    }

    fn install(&mut self, entries: &[Value], seed: &Endpoint) -> bool {
        let mut slots = vec![None; SLOT_COUNT];
        let mut replicas = HashMap::<usize, Vec<usize>>::new();
        let mut found = false;
        for entry in entries {
            let Value::Array(entry) = entry else { continue };
            let [
                Value::Int(first),
                Value::Int(last),
                master,
                replicas_for_slot @ ..,
            ] = entry.as_slice()
            else {
                continue;
            };
            let (Some(master), Some(range)) = (
                slot_endpoint(master, seed),
                slots.get_mut(*first as usize..=*last as usize),
            ) else {
                continue;
            };
            let primary = self.peer(master);
            range.fill(Some(primary));
            let targets = replicas.entry(primary).or_default();
            for endpoint in replicas_for_slot
                .iter()
                .filter_map(|node| slot_endpoint(node, seed))
            {
                let replica = self.peer(endpoint);
                if !targets.contains(&replica) {
                    targets.push(replica);
                }
            }
            found = true;
        }
        if found {
            self.slots = slots;
            for (index, peer) in self.peers.iter_mut().enumerate() {
                peer.replicas = replicas.remove(&index).unwrap_or_default();
            }
        }
        found
    }

    fn ready_peer(&mut self, vm: &mut Vm, primary: usize, use_replicas: bool) -> Result<usize> {
        let mode = if use_replicas { self.failover } else { 0 };
        if matches!(mode, 0 | 1) && self.connect(vm, primary).is_ok() {
            return Ok(primary);
        }
        if mode != 0 {
            let mut candidates = self.peers[primary].replicas.clone();
            if mode == 2 {
                candidates.push(primary);
            }
            candidates.sort_by_cached_key(|_| getrandom::u64().unwrap_or_default());
            for peer in candidates {
                if peer == primary {
                    if self.connect(vm, peer).is_ok() {
                        return Ok(peer);
                    }
                } else if self.peers[peer].readonly && self.peers[peer].connection.is_some() {
                    return Ok(peer);
                } else if matches!(
                    self.send(vm, peer, &redis::cmd("READONLY"), false),
                    Ok(Value::Okay)
                ) {
                    self.peers[peer].readonly = true;
                    return Ok(peer);
                }
            }
        }
        // Establish a connection before sending the actual command so a
        // fallback never replays a command with an unknown outcome.
        let mut primaries = std::collections::HashSet::new();
        for slot in 0..self.slots.len() {
            if let Some(peer) = self.slots[slot]
                && peer != primary
                && primaries.insert(peer)
                && self.connect(vm, peer).is_ok()
            {
                return Ok(peer);
            }
        }
        Err("Can't communicate with any node in the cluster".into())
    }

    fn routed(
        &mut self,
        vm: &mut Vm,
        key_slot: usize,
        command: &Cmd,
        readonly: bool,
    ) -> Result<Value> {
        let primary = self.slots[key_slot].ok_or("No cluster node owns the requested slot")?;
        let mut peer = self.ready_peer(vm, primary, readonly)?;
        let mut asking = false;
        for _ in 0..16 {
            let response = self.send(vm, peer, command, asking)?;
            let Value::ServerError(error) = &response else {
                return Ok(response);
            };
            if !matches!(error.code(), "MOVED" | "ASK") {
                return Ok(response);
            }
            let Some((slot, address)) = error.details().and_then(|details| details.split_once(' '))
            else {
                return Ok(response);
            };
            let Some(redirect) = endpoint(address.as_bytes(), self.peers[peer].endpoint.tls) else {
                return Ok(response);
            };
            peer = self.peer(redirect.clone());
            asking = error.code() == "ASK";
            self.redirect = Some(address.to_owned());
            if !asking
                && let Ok(slot) = slot.parse::<usize>()
                && let Some(&Some(owner)) = self.slots.get(slot)
            {
                if let Some(key) = &self.cache_key {
                    SLOT_CACHE.with_borrow_mut(|cache| cache.remove(key));
                }
                if self.peers[owner].replicas.contains(&peer) {
                    let Ok(Value::Array(entries)) =
                        self.send(vm, peer, redis::cmd("CLUSTER").arg("SLOTS"), false)
                    else {
                        return Err("Failed to remap cluster keyspace after failover".into());
                    };
                    if !self.install(&entries, &redirect) {
                        return Err("Failed to remap cluster keyspace after failover".into());
                    }
                } else {
                    self.slots[slot] = Some(peer);
                }
            }
        }
        Err("Too many cluster redirects".into())
    }

    pub fn query(&mut self, vm: &mut Vm, command: &Cmd) -> Result<Value> {
        let plan = self.plan(command.clone())?;
        self.execute(vm, plan)
    }

    fn plan(&self, command: Cmd) -> Result<Plan> {
        let args = command
            .args_iter()
            .filter_map(|arg| match arg {
                Arg::Simple(value) => Some(value),
                _ => None,
            })
            .collect::<Vec<_>>();
        let (name, keys) = args.split_first().ok_or("Empty cluster command")?;
        if *name == b"KEYS" {
            let mut visited = std::collections::HashSet::new();
            let parts = self
                .slots
                .iter()
                .enumerate()
                .filter_map(|(slot, owner)| {
                    let peer = (*owner)?;
                    visited.insert(peer).then(|| Part {
                        route: Route::Slot(slot),
                        command: command.clone(),
                        indices: Vec::new(),
                    })
                })
                .collect();
            return Ok(Plan {
                parts,
                merge: Merge::Concat,
                readonly: true,
            });
        }
        let merge = match *name {
            b"MGET" => Some(Merge::Values(keys.len())),
            b"MSET" => Some(Merge::Status),
            b"MSETNX" => Some(Merge::Each(keys.len() / 2)),
            b"DEL" | b"UNLINK" => Some(Merge::Count),
            _ => None,
        };
        if let Some(merge) = merge {
            let stride = if matches!(*name, b"MSET" | b"MSETNX") {
                2
            } else {
                1
            };
            return Ok(Plan {
                parts: split_by_slot(name, keys, stride),
                merge,
                readonly: readonly(name),
            });
        }
        let key = match *name {
            b"COMMAND" => None,
            b"EVAL" | b"EVAL_RO" | b"EVALSHA" | b"EVALSHA_RO" | b"FCALL" | b"FCALL_RO" => {
                keys.get(2)
            }
            b"XGROUP" | b"XINFO" | b"OBJECT" | b"BITOP" | b"ZDIFF" | b"ZINTER" | b"ZUNION"
            | b"LMPOP" | b"ZMPOP" | b"SINTERCARD" | b"ZINTERCARD" => keys.get(1),
            b"BLMPOP" | b"BZMPOP" => keys.get(2),
            b"XREAD" | b"XREADGROUP" => {
                let start = if *name == b"XREADGROUP" { 3 } else { 0 };
                keys.get(start..).and_then(|args| {
                    let (pairs, _) = args.as_chunks::<2>();
                    pairs
                        .iter()
                        .find_map(|[name, key]| (*name == b"STREAMS").then_some(key))
                })
            }
            _ => keys.first(),
        };
        let slot = key.map_or_else(
            || self.slots.iter().position(Option::is_some).unwrap_or(0),
            |key| slot(key),
        );
        let readonly = readonly(name);
        let mut plan = Plan::single(Route::Slot(slot), command);
        plan.readonly = readonly;
        Ok(plan)
    }

    fn execute(&mut self, vm: &mut Vm, plan: Plan) -> Result<Value> {
        let mut replies = Vec::with_capacity(plan.parts.len());
        for part in plan.parts {
            let response = match part.route {
                Route::Slot(slot) => self.routed(vm, slot, &part.command, plan.readonly)?,
                Route::Peer(peer) => self.send(vm, peer, &part.command, false)?,
            };
            if matches!(response, Value::ServerError(_)) {
                return Ok(response);
            }
            replies.push((part.indices, response));
        }
        Ok(plan.merge.fold(replies))
    }
}

fn slot_endpoint(node: &Value, seed: &Endpoint) -> Option<Endpoint> {
    let Value::Array(node) = node else {
        return None;
    };
    let [host, Value::Int(port), ..] = node.as_slice() else {
        return None;
    };
    let host = match host {
        Value::BulkString(host) if !host.is_empty() => host.as_slice(),
        _ => seed.host.as_slice(),
    };
    let mut endpoint = Endpoint::new(host, u16::try_from(*port).ok()?);
    endpoint.tls = seed.tls;
    Some(endpoint)
}

fn readonly(command: &[u8]) -> bool {
    matches!(
        command,
        b"GET"
            | b"GETDEL"
            | b"GETRANGE"
            | b"GETBIT"
            | b"BITCOUNT"
            | b"BITPOS"
            | b"OBJECT"
            | b"LCS"
            | b"DUMP"
            | b"MGET"
            | b"EXISTS"
            | b"TYPE"
            | b"STRLEN"
            | b"TTL"
            | b"PTTL"
            | b"EXPIRETIME"
            | b"PEXPIRETIME"
            | b"LINDEX"
            | b"LLEN"
            | b"LRANGE"
            | b"LPOS"
            | b"HGET"
            | b"HEXISTS"
            | b"HMGET"
            | b"HGETALL"
            | b"HLEN"
            | b"HKEYS"
            | b"HVALS"
            | b"HSTRLEN"
            | b"HSCAN"
            | b"HTTL"
            | b"HPTTL"
            | b"HEXPIRETIME"
            | b"HPEXPIRETIME"
            | b"SCARD"
            | b"SDIFF"
            | b"SISMEMBER"
            | b"SMEMBERS"
            | b"SMISMEMBER"
            | b"SSCAN"
            | b"SRANDMEMBER"
            | b"XREAD"
            | b"XRANGE"
            | b"XREVRANGE"
            | b"XPENDING"
            | b"XLEN"
            | b"ZRANGE"
            | b"ZRANGEBYLEX"
            | b"ZRANGEBYSCORE"
            | b"ZREVRANGE"
            | b"ZREVRANGEBYLEX"
            | b"ZREVRANGEBYSCORE"
            | b"ZCARD"
            | b"ZCOUNT"
            | b"ZLEXCOUNT"
            | b"ZRANK"
            | b"ZREVRANK"
            | b"ZSCORE"
            | b"ZMSCORE"
            | b"ZSCAN"
            | b"ZDIFF"
            | b"ZINTER"
            | b"ZUNION"
            | b"EVAL_RO"
            | b"EVALSHA_RO"
            | b"GEOHASH"
            | b"GEODIST"
            | b"GEOPOS"
            | b"GEORADIUS"
            | b"GEORADIUS_RO"
            | b"GEORADIUSBYMEMBER"
            | b"GEORADIUSBYMEMBER_RO"
            | b"GEOSEARCH"
            | b"HRANDFIELD"
            | b"ZRANDMEMBER"
            | b"SORT_RO"
            | b"VSIM"
            | b"VCARD"
            | b"VDIM"
            | b"VINFO"
            | b"VISMEMBER"
            | b"VEMB"
            | b"VRANDMEMBER"
            | b"VRANGE"
            | b"VLINKS"
            | b"VGETATTR"
            | b"PFCOUNT"
    )
}

#[derive(Clone, Copy)]
enum Route {
    Slot(usize),
    Peer(usize),
}

struct Part {
    route: Route,
    command: Cmd,
    indices: Vec<usize>,
}

enum Merge {
    Single,
    Concat,
    Values(usize),
    Each(usize),
    Count,
    Status,
}

impl Merge {
    fn fold(self, mut replies: Vec<(Vec<usize>, Value)>) -> Value {
        match self {
            Self::Single => replies.pop().map_or(Value::Nil, |(_, value)| value),
            Self::Concat => Value::Array(
                replies
                    .into_iter()
                    .flat_map(|(_, value)| match value {
                        Value::Array(values) => values,
                        _ => Vec::new(),
                    })
                    .collect(),
            ),
            Self::Values(length) => {
                let mut values = vec![Value::Nil; length];
                for (indices, response) in replies {
                    match response {
                        Value::Array(results) if results.len() == indices.len() => {
                            for (index, value) in indices.into_iter().zip(results) {
                                values[index] = value;
                            }
                        }
                        Value::Nil => {}
                        value => return value,
                    }
                }
                Value::Array(values)
            }
            Self::Each(length) => {
                let mut values = vec![Value::Nil; length];
                for (indices, response) in replies {
                    for index in indices {
                        values[index] = response.clone();
                    }
                }
                Value::Array(values)
            }
            Self::Count => {
                let mut total = 0;
                for (_, response) in replies {
                    match response {
                        Value::Int(count) => total += count,
                        value => return value,
                    }
                }
                Value::Int(total)
            }
            Self::Status => replies
                .into_iter()
                .map(|(_, value)| value)
                .find(|value| !matches!(value, Value::Okay))
                .unwrap_or(Value::Okay),
        }
    }
}

struct Plan {
    parts: Vec<Part>,
    merge: Merge,
    readonly: bool,
}

impl Plan {
    fn single(route: Route, command: Cmd) -> Self {
        Self {
            parts: vec![Part {
                route,
                command,
                indices: Vec::new(),
            }],
            merge: Merge::Single,
            readonly: false,
        }
    }
}

fn split_by_slot(name: &[u8], args: &[&[u8]], stride: usize) -> Vec<Part> {
    let mut groups = Vec::<Part>::new();
    for (index, pair) in args.chunks(stride).enumerate() {
        let slot = slot(pair[0]);
        if !groups
            .last()
            .is_some_and(|part| matches!(part.route, Route::Slot(previous) if slot == previous))
        {
            let mut command = Cmd::new();
            command.arg(name);
            groups.push(Part {
                route: Route::Slot(slot),
                command,
                indices: Vec::new(),
            });
        }
        let part = groups.last_mut().unwrap();
        part.indices.push(index);
        for argument in pair {
            part.command.arg(*argument);
        }
    }
    groups
}

fn cluster_construct(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let name = arg(args, 0);
    let (seeds, settings) = if vm.frames.last().is_some_and(|frame| frame.num_args < 2) {
        let Some(name) = name.as_zstr().filter(|name| !name.is_empty()) else {
            vm.throw_error(
                "RedisClusterException",
                "You must specify a name or pass seeds!",
            );
            return Zval::Null;
        };
        let Some(seeds) = named_ini(vm, b"redis.clusters.seeds", name) else {
            vm.throw_error("RedisClusterException", "Couldn't find seeds for cluster");
            return Zval::Null;
        };
        let settings = Settings {
            connect_timeout: named_ini(vm, b"redis.clusters.timeout", name)
                .as_ref()
                .map_or(0.0, to_double),
            read_timeout: named_ini(vm, b"redis.clusters.read_timeout", name)
                .as_ref()
                .map_or(0.0, to_double),
            persistent: named_ini(vm, b"redis.clusters.persistent", name).is_some_and(|value| {
                value.as_zstr().is_some_and(|value| {
                    matches!(
                        value.as_bytes().to_ascii_lowercase().as_slice(),
                        b"true" | b"yes" | b"1"
                    )
                })
            }),
            auth: named_ini(vm, b"redis.clusters.auth", name)
                .map_or_else(Vec::new, |value| auth_parts(vm, &value)),
            ..Settings::default()
        };
        (seeds, settings)
    } else {
        (
            arg(args, 1),
            Settings {
                connect_timeout: to_double(&arg(args, 2)),
                read_timeout: to_double(&arg(args, 3)),
                persistent: truthy(&arg(args, 4)),
                auth: auth_parts(vm, &arg(args, 5)),
                context: context(vm, Some(arg(args, 6))),
                ..Settings::default()
            },
        )
    };
    let seed_list = seeds
        .as_arr()
        .into_iter()
        .flat_map(|seeds| seeds.iter())
        .filter_map(|(_, seed)| endpoint(&vm.zval_to_bytes_silent(&seed.deref()), false))
        .collect();
    let object = client(vm);
    match Cluster::discover(vm, settings, seed_list) {
        Some(cluster) => with_client(&object, |client| client.cluster = Some(cluster)),
        None if vm.exception.is_none() => vm.throw_error(
            "RedisClusterException",
            "Couldn't map cluster keyspace using any provided seed",
        ),
        None => {}
    }
    Zval::Null
}

pub(super) fn query_php(vm: &mut Vm, object: &ZObj, command: Cmd, reply: Reply) -> Zval {
    if let Some(warning) = multi_key_warning(&command) {
        vm.warn(format!("{}(): {warning}", vm.current_function_name()));
        return FALSE;
    }
    request_cluster(vm, object, |cluster| cluster.plan(command), reply)
}

fn same_slot<'a>(mut keys: impl Iterator<Item = &'a [u8]>) -> bool {
    let Some(first) = keys.next() else {
        return true;
    };
    let first = slot(first);
    keys.all(|key| slot(key) == first)
}

fn multi_key_warning(command: &Cmd) -> Option<&'static str> {
    let mut args = command.args_iter().filter_map(|arg| match arg {
        Arg::Simple(value) => Some(value),
        _ => None,
    });
    let (name, key) = (args.next()?, args.next()?);
    match name {
        b"TOUCH" | b"EXISTS" | b"PFMERGE" => (!same_slot(std::iter::once(key).chain(args)))
            .then_some("Not all keys hash to the same slot!"),
        b"BITOP" => (!same_slot(args)).then_some("Warning, not all keys hash to the same slot!"),
        b"LCS" | b"COPY" if !same_slot(std::iter::once(key).chain(args.by_ref().take(1))) => {
            Some(if name == b"LCS" {
                "Warning, not all keys hash to the same slot!"
            } else {
                "Keys must hash to the same slot!"
            })
        }
        b"ZRANGESTORE" if !same_slot(std::iter::once(key).chain(args.by_ref().take(1))) => {
            Some("destination and source keys must map to the same slot")
        }
        b"SINTERCARD" | b"ZINTERCARD" => {
            let count = std::str::from_utf8(key).ok()?.parse::<usize>().ok()?;
            (!same_slot(args.take(count))).then_some("All keys don't hash to the same slot")
        }
        b"SMOVE" | b"LMOVE" | b"BLMOVE" | b"RENAME" | b"RENAMENX" | b"RPOPLPUSH"
            if !same_slot(std::iter::once(key).chain(args.by_ref().take(1))) =>
        {
            Some(match name {
                b"SMOVE" => "Source and destination keys don't hash to the same slot!",
                b"LMOVE" | b"BLMOVE" => "Both keys must hash to the same slot!",
                _ => "Keys don't hash to the same slot",
            })
        }
        b"EVAL" | b"EVALSHA" | b"EVAL_RO" | b"EVALSHA_RO" => {
            let count = std::str::from_utf8(args.next()?)
                .ok()?
                .parse::<usize>()
                .ok()?;
            (!same_slot(args.take(count))).then_some("All keys do not map to the same slot")
        }
        b"ZDIFF" | b"ZINTER" | b"ZUNION" => {
            let count = std::str::from_utf8(key).ok()?.parse::<usize>().ok()?;
            (!same_slot(args.take(count))).then_some("Not all keys map to the same slot!")
        }
        b"ZDIFFSTORE" | b"ZINTERSTORE" | b"ZUNIONSTORE" => {
            let count = std::str::from_utf8(args.next()?)
                .ok()?
                .parse::<usize>()
                .ok()?;
            (!same_slot(std::iter::once(key).chain(args.take(count))))
                .then_some("All keys must hash to the same slot")
        }
        _ => None,
    }
}

pub(super) fn mode(cluster: &Cluster) -> i64 {
    if cluster.transaction.is_some() {
        MULTI
    } else {
        ATOMIC
    }
}

pub(super) fn scan_request(
    vm: &mut Vm,
    object: &ZObj,
    command: &Cmd,
    receiver: Option<&Zval>,
    options: &Options,
) -> Result<Option<Value>> {
    let Some(mut cluster) = with_client(object, |client| client.cluster.take()) else {
        return Ok(None);
    };
    let response = if let Some(receiver) = receiver {
        match receiver_slot(&cluster, receiver, options) {
            Ok(slot) => cluster.routed(vm, slot, command, true).map(Some),
            Err(warning) => {
                with_client(object, |client| client.cluster = Some(cluster));
                vm.warn(format!("{}(): {warning}", vm.current_function_name()));
                return Ok(None);
            }
        }
    } else {
        cluster.query(vm, command).map(Some)
    };
    with_client(object, |client| client.cluster = Some(cluster));
    response
}

fn receiver_slot(cluster: &Cluster, receiver: &Zval, options: &Options) -> Result<usize> {
    if let Zval::Str(key) = receiver {
        return Ok(slot(&options.key(key)));
    }
    if let Some(address) = receiver.as_arr()
        && let Some(Zval::Str(host)) = address.query_int(0, Zval::deref)
        && let Some(Zval::Long(port)) = address.query_int(1, Zval::deref)
    {
        return cluster
            .slots
            .iter()
            .position(|owner| {
                owner.is_some_and(|peer| {
                    let endpoint = &cluster.peers[peer].endpoint;
                    endpoint.host == host.as_bytes() && i64::from(endpoint.port) == port
                })
            })
            .ok_or_else(|| format!("Unknown node {}:{port}", host.to_string_lossy()));
    }
    Err("Directed commands must be passed a key or [host,port] array".into())
}

fn request_cluster(
    vm: &mut Vm,
    object: &ZObj,
    plan: impl FnOnce(&mut Cluster) -> Result<Plan>,
    reply: Reply,
) -> Zval {
    let Some(mut cluster) = with_client(object, |client| client.cluster.take()) else {
        return FALSE;
    };
    let response = plan(&mut cluster).and_then(|plan| {
        if let Some(mut transaction) = cluster.transaction.take() {
            let outcome = transaction.enqueue(vm, &mut cluster, plan, reply);
            if outcome.is_ok() {
                cluster.transaction = Some(transaction);
            } else {
                transaction.discard(vm, &mut cluster);
            }
            outcome
        } else {
            cluster.execute(vm, plan).map(|value| Some((reply, value)))
        }
    });
    with_client(object, |client| client.cluster = Some(cluster));
    match response {
        Ok(Some((reply, value))) => decode_reply(vm, object, reply, value),
        Ok(None) => Zval::from(object.clone()),
        Err(error) => {
            if vm.exception.is_none() {
                vm.throw_error("RedisClusterException", error);
            }
            FALSE
        }
    }
}

fn directed(vm: &mut Vm, args: &mut CallArgs, method: &str, mut reply: Reply) -> Zval {
    let object = client(vm);
    let receiver = arg(args, 0);
    let Some((slot, transaction)) = with_client(&object, |client| {
        let cluster = client.cluster.as_ref()?;
        Some((
            receiver_slot(cluster, &receiver, &client.options),
            cluster.transaction.is_some(),
        ))
    }) else {
        return FALSE;
    };
    if transaction
        && matches!(
            method,
            "CLUSTER" | "SCRIPT" | "CONFIG" | "PUBSUB" | "SLOWLOG"
        )
    {
        vm.warn(format!(
            "{}(): Command can't be issued in MULTI mode",
            vm.current_function_name()
        ));
        return FALSE;
    }
    let slot = match slot {
        Ok(slot) => slot,
        Err(warning) => {
            vm.warn(format!("{}(): {warning}", vm.current_function_name()));
            return FALSE;
        }
    };
    let mut command = Cmd::new();
    if method != "RAWCOMMAND" {
        command.arg(method.as_bytes());
    }
    match method {
        "RAWCOMMAND" => {
            reply = commands::raw_reply(&arg(args, 1));
            for value in args.slice(1..).iter() {
                let Some(value) = vm.to_zstr(&value.deref()) else {
                    return FALSE;
                };
                command.arg(value.as_bytes());
            }
        }
        "FLUSHDB" | "FLUSHALL" => {
            if truthy(&arg(args, 1)) {
                command.arg("ASYNC");
            }
        }
        "SCRIPT" => {
            if commands::script_arguments(vm, &args.slice(1..), &mut command).is_none() {
                return FALSE;
            }
        }
        "ACL" => {
            let Some(acl_reply) = admin::acl(vm, &args.slice(1..), &mut command, true) else {
                return FALSE;
            };
            reply = acl_reply;
        }
        "CLIENT" => {
            let operation = arg(args, 1);
            let operation = operation.as_zstr().map_or(&[][..], |str| str.as_bytes());
            reply = match operation.to_ascii_uppercase().as_slice() {
                b"LIST" => Reply::ClientInfo(true),
                b"GETNAME" => Reply::Bulk,
                b"KILL" | b"SETNAME" => Reply::Status,
                _ => {
                    vm.warn("RedisCluster::client(): Invalid CLIENT subcommand (LIST, KILL, GETNAME, and SETNAME are valid");
                    return FALSE;
                }
            };
            command.arg(operation);
            if let Some(value) = arg(args, 2).as_zstr() {
                command.arg(value.as_bytes());
            }
        }
        "WAITAOF" => {
            for index in 1..4 {
                let value = to_long(&arg(args, index));
                if value < 0 {
                    vm.warn("RedisCluster::waitaof(): No arguments can be negative");
                    return FALSE;
                }
                command.arg(value);
            }
        }
        _ => {
            for value in args.slice(1..).iter() {
                if !value.is_null() {
                    let Some(value) = vm.to_zstr(&value.deref()) else {
                        return FALSE;
                    };
                    command.arg(value.as_bytes());
                }
            }
        }
    }
    request_cluster(
        vm,
        &object,
        |cluster| {
            let route = if receiver.as_arr().is_some() && method != "ECHO" {
                Route::Peer(cluster.slots[slot].ok_or("No cluster node owns the requested slot")?)
            } else {
                Route::Slot(slot)
            };
            let mut plan = Plan::single(route, command);
            plan.readonly = method == "ECHO";
            Ok(plan)
        },
        reply,
    )
}

pub(super) fn subscription_connection(vm: &mut Vm, object: &ZObj) -> Result<Connection> {
    let settings = with_client(object, |client| {
        let cluster = client.cluster.as_ref().ok_or("Cluster is disconnected")?;
        if cluster.transaction.is_some() {
            return Err("Subscription is unavailable in MULTI mode");
        }
        let mut owners = cluster.slots.iter().flatten();
        let span = owners.clone().count() as u64;
        let offset = getrandom::u64()
            .unwrap_or_default()
            .checked_rem(span)
            .ok_or("No cluster primary is available")?;
        let peer = *owners
            .nth(offset as usize)
            .ok_or("No cluster primary is available")?;
        let mut settings = cluster.settings.clone();
        settings.endpoint = cluster.peers[peer].endpoint.clone();
        settings.persistent = false;
        Ok(settings)
    })?;
    settings.open(vm, 0)
}

fn masters(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    with_client(&client(vm), |client| {
        let Some(cluster) = &client.cluster else {
            return list(Vec::new());
        };
        let mut seen = std::collections::HashSet::new();
        list(
            cluster
                .slots
                .iter()
                .flatten()
                .filter_map(|&index| {
                    if !seen.insert(index) {
                        return None;
                    }
                    let endpoint = &cluster.peers[index].endpoint;
                    Some(list(vec![
                        Zval::from(endpoint.host.as_slice()),
                        Zval::Long(endpoint.port.into()),
                    ]))
                })
                .collect(),
        )
    })
}

fn last_redirect(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    with_client(&client(vm), |client| {
        client
            .cluster
            .as_ref()
            .and_then(|cluster| cluster.redirect.clone())
            .map_or(Zval::Null, Zval::from)
    })
}

fn close(vm: &mut Vm, _: &mut CallArgs) -> Zval {
    with_client(&client(vm), |client| {
        let Some(cluster) = &mut client.cluster else {
            return FALSE;
        };
        client.connection = None;
        client.subscriptions = pubsub::Subscriptions::default();
        cluster.transaction = None;
        for peer in &mut cluster.peers {
            peer.connection = None;
            peer.watching = false;
        }
        Zval::Bool(true)
    })
}

use crate::extension::{ClassDefinition, NativeClassHandlers};

macro_rules! cluster_methods {
    ($($name:literal = $signature:literal => $handler:expr;)*) => {
        static HANDLERS: NativeClassHandlers = NativeClassHandlers {
            create: Some(create),
            ..NativeClassHandlers::new("rediscluster", &[$(($name, $handler)),*])
        };
        static EXCEPTION: NativeClassHandlers = NativeClassHandlers::new("redisclusterexception", &[]);

        pub(super) const CLASS: ClassDefinition = ClassDefinition {
            name: "RedisCluster",
            declaration: concat!(
                "/** @not-serializable */ class RedisCluster {",
                cluster_constants!(),
                $($signature, " {}",)*
                "}"
            ),
            handlers: &HANDLERS,
            clone: None,
        };

        pub(super) const EXCEPTION_CLASS: ClassDefinition = ClassDefinition {
            name: "RedisClusterException",
            declaration: "class RedisClusterException extends RuntimeException {}",
            handlers: &EXCEPTION,
            clone: None,
        };
    };
}

macro_rules! cluster_constants {
    () => {
        concat!(
            "public const OPT_SLAVE_FAILOVER = 5;",
            "public const FAILOVER_NONE = 0;",
            "public const FAILOVER_ERROR = 1;",
            "public const FAILOVER_DISTRIBUTE = 2;",
            "public const FAILOVER_DISTRIBUTE_SLAVES = 3;",
        )
    };
}

cluster_methods! {
    "acl" = "public function acl(string|array $key_or_address, string $subcmd, string ...$args): mixed" => |vm, args| directed(vm, args, "ACL", Reply::Raw);
    "client" = "public function client(string|array $key_or_address, string $subcommand, ?string $arg = null): array|string|bool" => |vm, args| directed(vm, args, "CLIENT", Reply::Raw);
    "command" = "public function command(mixed ...$extra_args): mixed" => admin::command;
    "config" = "public function config(string|array $key_or_address, string $subcommand, mixed ...$extra_args): mixed" => |vm, args| directed(vm, args, "CONFIG", Reply::Raw);
    "keys" = "public function keys(string $pattern): RedisCluster|array|false" => |vm, args| commands::simple(vm, args, "KEYS", "k", Reply::Strings);
    "publish" = "public function publish(string $channel, string $message): RedisCluster|bool|int" => |vm, args| commands::simple(vm, args, "PUBLISH", "ks", Reply::Count);
    "pubsub" = "public function pubsub(string|array $key_or_address, string ...$values): mixed" => |vm, args| directed(vm, args, "PUBSUB", Reply::Raw);
    "subscribe" = "public function subscribe(array $channels, callable $cb): void" => |vm, args| pubsub::subscribe(vm, args, "SUBSCRIBE", 0);
    "psubscribe" = "public function psubscribe(array $patterns, callable $callback): void" => |vm, args| pubsub::subscribe(vm, args, "PSUBSCRIBE", 1);
    "unsubscribe" = "public function unsubscribe(array $channels): bool|array" => |vm, args| pubsub::unsubscribe(vm, args, "UNSUBSCRIBE", 0);
    "punsubscribe" = "public function punsubscribe(string $pattern, string ...$other_patterns): bool|array" => |vm, args| pubsub::unsubscribe(vm, args, "PUNSUBSCRIBE", 1);
    "slowlog" = "public function slowlog(string|array $key_or_address, mixed ...$args): mixed" => |vm, args| directed(vm, args, "SLOWLOG", Reply::Raw);
    "expiremember" = "public function expiremember(string $key, string $field, int $ttl, ?string $unit = null): Redis|int|false" => |vm, args| commands::simple(vm, args, "EXPIREMEMBER", "ksss", Reply::Count);
    "expirememberat" = "public function expirememberat(string $key, string $field, int $timestamp): Redis|int|false" => |vm, args| commands::simple(vm, args, "EXPIREMEMBERAT", "kss", Reply::Count);
    "zrevrangebylex" = "public function zrevrangebylex(string $key, string $min, string $max, ?array $options = null): RedisCluster|bool|array" => |vm, args| commands::dispatch(vm, args, "ZREVRANGEBYLEX");
    "discard" = "public function discard(): bool" => transaction::discard;
    "exec" = "public function exec(): array|false" => transaction::exec;
    "hscan" = "public function hscan(string $key, null|int|string &$iterator, ?string $pattern = null, int $count = 0): array|bool" => |vm, args| commands::scan(vm, args, "HSCAN");
    "multi" = "public function multi(int $value = Redis::MULTI): RedisCluster|bool" => transaction::multi;
    "unwatch" = "public function unwatch(): bool" => transaction::unwatch;
    "watch" = "public function watch(string $key, string ...$other_keys): RedisCluster|bool" => transaction::watch;
    "__construct" = "public function __construct(?string $name, ?array $seeds = null, int|float $timeout = 0, int|float $read_timeout = 0, bool $persistent = false, mixed $auth = null, ?array $context = null)" => cluster_construct;
    "_compress" = "public function _compress(string $value): string" => |vm, args| codec(vm, args, "_compress");
    "_uncompress" = "public function _uncompress(string $value): string" => |vm, args| codec(vm, args, "_uncompress");
    "_serialize" = "public function _serialize(mixed $value): string|bool" => |vm, args| codec(vm, args, "_serialize");
    "_unserialize" = "public function _unserialize(string $value): mixed" => |vm, args| codec(vm, args, "_unserialize");
    "_pack" = "public function _pack(mixed $value): string" => |vm, args| codec(vm, args, "_pack");
    "_unpack" = "public function _unpack(string $value): mixed" => |vm, args| codec(vm, args, "_unpack");
    "_prefix" = "public function _prefix(string $key): string|bool" => |vm, args| codec(vm, args, "_prefix");
    "_masters" = "public function _masters(): array" => masters;
    "_redir" = "public function _redir(): ?string" => last_redirect;
    "blmpop" = "public function blmpop(float $timeout, array $keys, string $from, int $count = 1): RedisCluster|array|null|false" => |vm, args| pop::call(vm, args, "BLMPOP");
    "blpop" = "public function blpop(string|array $key, string|float|int $timeout_or_key, mixed ...$extra_args): RedisCluster|array|null|false" => |vm, args| pop::call(vm, args, "BLPOP");
    "brpop" = "public function brpop(string|array $key, string|float|int $timeout_or_key, mixed ...$extra_args): RedisCluster|array|null|false" => |vm, args| pop::call(vm, args, "BRPOP");
    "brpoplpush" = "public function brpoplpush(string $srckey, string $deskey, int $timeout): mixed" => |vm, args| pop::call(vm, args, "BRPOPLPUSH");
    "bzmpop" = "public function bzmpop(float $timeout, array $keys, string $from, int $count = 1): RedisCluster|array|null|false" => |vm, args| pop::call(vm, args, "BZMPOP");
    "bzpopmax" = "public function bzpopmax(string|array $key, string|int $timeout_or_key, mixed ...$extra_args): array" => |vm, args| pop::call(vm, args, "BZPOPMAX");
    "bzpopmin" = "public function bzpopmin(string|array $key, string|int $timeout_or_key, mixed ...$extra_args): array" => |vm, args| pop::call(vm, args, "BZPOPMIN");
    "lmpop" = "public function lmpop(array $keys, string $from, int $count = 1): RedisCluster|array|null|false" => |vm, args| pop::call(vm, args, "LMPOP");
    "lpos" = "public function lpos(string $key, mixed $value, ?array $options = null): Redis|null|bool|int|array" => |vm, args| pop::call(vm, args, "LPOS");
    "zmpop" = "public function zmpop(array $keys, string $from, int $count = 1): RedisCluster|array|null|false" => |vm, args| pop::call(vm, args, "ZMPOP");
    "bitop" = "public function bitop(string $operation, string $deskey, string $srckey, string ...$otherkeys): RedisCluster|bool|int" => |vm, args| commands::dispatch(vm, args, "BITOP");
    "bitpos" = "public function bitpos(string $key, bool $bit, int $start = 0, int $end = -1, bool $bybit = false): RedisCluster|int|false" => |vm, args| commands::dispatch(vm, args, "BITPOS");
    "copy" = "public function copy(string $src, string $dst, ?array $options = null): RedisCluster|bool" => |vm, args| commands::dispatch(vm, args, "COPY");
    "lcs" = "public function lcs(string $key1, string $key2, ?array $options = null): RedisCluster|string|array|int|false" => |vm, args| commands::dispatch(vm, args, "LCS");
    "object" = "public function object(string $subcommand, string $key): RedisCluster|int|string|false" => |vm, args| commands::dispatch(vm, args, "OBJECT");
    "restore" = "public function restore(string $key, int $timeout, string $value, ?array $options = null): RedisCluster|bool" => |vm, args| commands::dispatch(vm, args, "RESTORE");
    "sintercard" = "public function sintercard(array $keys, int $limit = -1): RedisCluster|int|false" => |vm, args| commands::dispatch(vm, args, "SINTERCARD");
    "zintercard" = "public function zintercard(array $keys, int $limit = -1): RedisCluster|int|false" => |vm, args| commands::dispatch(vm, args, "ZINTERCARD");
    "bgrewriteaof" = "public function bgrewriteaof(string|array $key_or_address): RedisCluster|bool" => |vm, args| directed(vm, args, "BGREWRITEAOF", Reply::Status);
    "bgsave" = "public function bgsave(string|array $key_or_address): RedisCluster|bool" => |vm, args| directed(vm, args, "BGSAVE", Reply::Status);
    "cluster" = "public function cluster(string|array $key_or_address, string $command, mixed ...$extra_args): mixed" => |vm, args| directed(vm, args, "CLUSTER", Reply::Raw);
    "echo" = "public function echo(string|array $key_or_address, string $msg): RedisCluster|string|false" => |vm, args| directed(vm, args, "ECHO", Reply::Data);
    "flushall" = "public function flushall(string|array $key_or_address, bool $async = false): RedisCluster|bool" => |vm, args| directed(vm, args, "FLUSHALL", Reply::Status);
    "flushdb" = "public function flushdb(string|array $key_or_address, bool $async = false): RedisCluster|bool" => |vm, args| directed(vm, args, "FLUSHDB", Reply::Status);
    "lastsave" = "public function lastsave(string|array $key_or_address): RedisCluster|int|false" => |vm, args| directed(vm, args, "LASTSAVE", Reply::Count);
    "randomkey" = "public function randomkey(string|array $key_or_address): RedisCluster|bool|string" => |vm, args| directed(vm, args, "RANDOMKEY", Reply::Data);
    "role" = "public function role(string|array $key_or_address): mixed" => |vm, args| directed(vm, args, "ROLE", Reply::Raw);
    "save" = "public function save(string|array $key_or_address): RedisCluster|bool" => |vm, args| directed(vm, args, "SAVE", Reply::Status);
    "script" = "public function script(string|array $key_or_address, mixed ...$args): mixed" => |vm, args| directed(vm, args, "SCRIPT", Reply::Raw);
    "waitaof" = "public function waitaof(string|array $key_or_address, int $numlocal, int $numreplicas, int $timeout): RedisCluster|array|false" => |vm, args| directed(vm, args, "WAITAOF", Reply::Raw);
    "decrbyfloat" = "public function decrbyfloat(string $key, float $value): float" => |vm, args| commands::simple(vm, args, "DECRBYFLOAT", "ks", Reply::Float);
    "delifeq" = "public function delifeq(string $key, mixed $value): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "DELIFEQ", "kv", Reply::Count);
    "getwithmeta" = "public function getWithMeta(string $key): RedisCluster|array|false" => |vm, args| commands::simple(vm, args, "GET", "k", Reply::DataWithMetadata);
    "hgetwithmeta" = "public function hgetWithMeta(string $key, string $member): mixed" => |vm, args| commands::simple(vm, args, "HGET", "ks", Reply::DataWithMetadata);
    "hrandfield" = "public function hrandfield(string $key, ?array $options = null): RedisCluster|string|array" => |vm, args| commands::dispatch(vm, args, "HRANDFIELD");
    "sort" = "public function sort(string $key, ?array $options = null): RedisCluster|array|bool|int|string" => |vm, args| sort::call(vm, args, "SORT");
    "sort_ro" = "public function sort_ro(string $key, ?array $options = null): RedisCluster|array|bool|int|string" => |vm, args| sort::call(vm, args, "SORT_RO");
    "vadd" = "public function vadd(string $key, array $values, mixed $element, array|null $options = null): RedisCluster|int|false" => |vm, args| vector::call(vm, args, "VADD");
    "vcard" = "public function vcard(string $key): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "VCARD", "k", Reply::Count);
    "vdim" = "public function vdim(string $key): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "VDIM", "k", Reply::Count);
    "vemb" = "public function vemb(string $key, mixed $member, bool $raw = false): RedisCluster|array|false" => |vm, args| vector::call(vm, args, "VEMB");
    "vgetattr" = "public function vgetattr(string $key, mixed $member, bool $decode = true): RedisCluster|array|string|false" => |vm, args| vector::call(vm, args, "VGETATTR");
    "vinfo" = "public function vinfo(string $key): RedisCluster|array|false" => |vm, args| vector::call(vm, args, "VINFO");
    "vismember" = "public function vismember(string $key, mixed $member): RedisCluster|bool" => |vm, args| commands::simple(vm, args, "VISMEMBER", "kv", Reply::Bool);
    "vlinks" = "public function vlinks(string $key, mixed $member, bool $withscores = false): RedisCluster|array|false" => |vm, args| vector::call(vm, args, "VLINKS");
    "vrandmember" = "public function vrandmember(string $key, int $count = 0): RedisCluster|array|string|false" => |vm, args| vector::call(vm, args, "VRANDMEMBER");
    "vrange" = "public function vrange(string $key, string $min, string $max, int $count = -1): RedisCluster|array|false" => |vm, args| vector::call(vm, args, "VRANGE");
    "vrem" = "public function vrem(string $key, mixed $member): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "VREM", "kv", Reply::Count);
    "vsetattr" = "public function vsetattr(string $key, mixed $member, array|string $attributes): RedisCluster|int|false" => |vm, args| vector::call(vm, args, "VSETATTR");
    "vsim" = "public function vsim(string $key, mixed $member, array|null $options = null): RedisCluster|array|false" => |vm, args| vector::call(vm, args, "VSIM");
    "zrandmember" = "public function zrandmember(string $key, ?array $options = null): RedisCluster|string|array" => |vm, args| commands::dispatch(vm, args, "ZRANDMEMBER");
    "zrangestore" = "public function zrangestore(string $dstkey, string $srckey, int $start, int $end, array|bool|null $options = null): RedisCluster|int|false" => |vm, args| commands::dispatch(vm, args, "ZRANGESTORE");
    "append" = "public function append(string $key, mixed $value): RedisCluster|int|bool" => |vm, args| commands::simple(vm, args, "APPEND", "ks", Reply::Count);
    "bitcount" = "public function bitcount(string $key, int $start = 0, int $end = -1, bool $bybit = false): RedisCluster|bool|int" => |vm, args| commands::dispatch(vm, args, "BITCOUNT");
    "blmove" = "public function blmove(string $src, string $dst, string $wherefrom, string $whereto, float $timeout): Redis|string|false" => |vm, args| commands::simple(vm, args, "BLMOVE", "kksss", Reply::Data);
    "clearlasterror" = "public function clearlasterror(): bool" => |vm, _| property(vm, "clearLastError");
    "close" = "public function close(): bool" => close;
    "dbsize" = "public function dbsize(array|string $key_or_address): RedisCluster|int" => |vm, args| directed(vm, args, "DBSIZE", Reply::Count);
    "decr" = "public function decr(string $key, int $by = 1): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "DECRBY", "ks", Reply::Count);
    "decrby" = "public function decrby(string $key, int $value): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "DECRBY", "ks", Reply::Count);
    "del" = "public function del(array|string $key, string ...$other_keys): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "DEL", "K", Reply::Count);
    "dump" = "public function dump(string $key): RedisCluster|string|false" => |vm, args| commands::simple(vm, args, "DUMP", "k", Reply::Bulk);
    "eval" = "public function eval(string $script, array $args = [], int $num_keys = 0): mixed" => |vm, args| commands::dispatch(vm, args, "EVAL");
    "eval_ro" = "public function eval_ro(string $script, array $args = [], int $num_keys = 0): mixed" => |vm, args| commands::dispatch(vm, args, "EVAL_RO");
    "evalsha" = "public function evalsha(string $script_sha, array $args = [], int $num_keys = 0): mixed" => |vm, args| commands::dispatch(vm, args, "EVALSHA");
    "evalsha_ro" = "public function evalsha_ro(string $script_sha, array $args = [], int $num_keys = 0): mixed" => |vm, args| commands::dispatch(vm, args, "EVALSHA_RO");
    "exists" = "public function exists(mixed $key, mixed ...$other_keys): RedisCluster|int|bool" => |vm, args| commands::simple(vm, args, "EXISTS", "K", Reply::Count);
    "expire" = "public function expire(string $key, int $timeout, ?string $mode = null): RedisCluster|bool" => |vm, args| commands::simple(vm, args, "EXPIRE", "kss", Reply::Bool);
    "expireat" = "public function expireat(string $key, int $timestamp, ?string $mode = null): RedisCluster|bool" => |vm, args| commands::simple(vm, args, "EXPIREAT", "kss", Reply::Bool);
    "expiretime" = "public function expiretime(string $key): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "EXPIRETIME", "k", Reply::Count);
    "getbit" = "public function getbit(string $key, int $value): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "GETBIT", "ks", Reply::Count);
    "getex" = "public function getex(string $key, array $options = []): RedisCluster|string|false" => |vm, args| commands::dispatch(vm, args, "GETEX");
    "hdel" = "public function hdel(string $key, string $member, string ...$other_members): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "HDEL", "kS", Reply::Count);
    "hexists" = "public function hexists(string $key, string $member): RedisCluster|bool" => |vm, args| commands::simple(vm, args, "HEXISTS", "ks", Reply::Bool);
    "hincrby" = "public function hincrby(string $key, string $member, int $value): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "HINCRBY", "kss", Reply::Count);
    "hincrbyfloat" = "public function hincrbyfloat(string $key, string $member, float $value): RedisCluster|float|false" => |vm, args| commands::simple(vm, args, "HINCRBYFLOAT", "kss", Reply::Float);
    "hmget" = "public function hmget(string $key, array $keys): RedisCluster|array|false" => |vm, args| commands::dispatch(vm, args, "HMGET");
    "hmset" = "public function hmset(string $key, array $key_values): RedisCluster|bool" => |vm, args| commands::dispatch(vm, args, "HMSET");
    "hset" = "public function hset(string $key, string $member, mixed $value): RedisCluster|int|false" => |vm, args| commands::dispatch(vm, args, "HSET");
    "hsetnx" = "public function hsetnx(string $key, string $member, mixed $value): RedisCluster|bool" => |vm, args| commands::simple(vm, args, "HSETNX", "ksv", Reply::Bool);
    "lget" = "public function lget(string $key, int $index): RedisCluster|string|bool" => |vm, args| commands::simple(vm, args, "LINDEX", "ks", Reply::Data);
    "linsert" = "public function linsert(string $key, string $pos, mixed $pivot, mixed $value): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "LINSERT", "ksvv", Reply::Count);
    "lmove" = "public function lmove(string $src, string $dst, string $wherefrom, string $whereto): Redis|string|false" => |vm, args| commands::simple(vm, args, "LMOVE", "kkss", Reply::Data);
    "lpush" = "public function lpush(string $key, mixed $value, mixed ...$other_values): RedisCluster|int|bool" => |vm, args| commands::simple(vm, args, "LPUSH", "kV", Reply::Count);
    "lrem" = "public function lrem(string $key, mixed $value, int $count = 0): RedisCluster|int|bool" => |vm, args| commands::dispatch(vm, args, "LREM");
    "pexpiretime" = "public function pexpiretime(string $key): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "PEXPIRETIME", "k", Reply::Count);
    "geoadd" = "public function geoadd(string $key, float $lng, float $lat, string $member, mixed ...$other_triples_and_options): RedisCluster|int|false" => |vm, args| geo::call(vm, args, "GEOADD");
    "geodist" = "public function geodist(string $key, string $src, string $dest, ?string $unit = null): RedisCluster|float|false" => |vm, args| commands::simple(vm, args, "GEODIST", "ksss", Reply::Float);
    "geohash" = "public function geohash(string $key, string $member, string ...$other_members): RedisCluster|array|false" => |vm, args| commands::simple(vm, args, "GEOHASH", "kV", Reply::ClusterGeoHash);
    "geopos" = "public function geopos(string $key, string $member, string ...$other_members): RedisCluster|array|false" => |vm, args| commands::simple(vm, args, "GEOPOS", "kV", Reply::GeoPositions);
    "georadius" = "public function georadius(string $key, float $lng, float $lat, float $radius, string $unit, array $options = []): mixed" => |vm, args| geo::call(vm, args, "GEORADIUS");
    "georadius_ro" = "public function georadius_ro(string $key, float $lng, float $lat, float $radius, string $unit, array $options = []): mixed" => |vm, args| geo::call(vm, args, "GEORADIUS_RO");
    "georadiusbymember" = "public function georadiusbymember(string $key, string $member, float $radius, string $unit, array $options = []): mixed" => |vm, args| geo::call(vm, args, "GEORADIUSBYMEMBER");
    "georadiusbymember_ro" = "public function georadiusbymember_ro(string $key, string $member, float $radius, string $unit, array $options = []): mixed" => |vm, args| geo::call(vm, args, "GEORADIUSBYMEMBER_RO");
    "geosearch" = "public function geosearch(string $key, array|string $position, array|int|float $shape, string $unit, array $options = []): RedisCluster|array" => |vm, args| geo::call(vm, args, "GEOSEARCH");
    "geosearchstore" = "public function geosearchstore(string $dst, string $src, array|string $position, array|int|float $shape, string $unit, array $options = []): RedisCluster|array|int|false" => |vm, args| geo::call(vm, args, "GEOSEARCHSTORE");
    "hexpire" = "public function hexpire(string $key, int $ttl, array $fields, ?string $mode = NULL): RedisCluster|array|false" => |vm, args| hash_fields::call(vm, args, "HEXPIRE");
    "hexpireat" = "public function hexpireat(string $key, int $time, array $fields, ?string $mode = NULL): RedisCluster|array|false" => |vm, args| hash_fields::call(vm, args, "HEXPIREAT");
    "hexpiretime" = "public function hexpiretime(string $key, array $fields): RedisCluster|array|false" => |vm, args| hash_fields::call(vm, args, "HEXPIRETIME");
    "hgetdel" = "public function hgetdel(string $key, array $fields): RedisCluster|array|false" => |vm, args| hash_fields::call(vm, args, "HGETDEL");
    "hgetex" = "public function hgetex(string $key, array $fields, string|array|null $expiry = null): RedisCluster|array|false" => |vm, args| hash_fields::call(vm, args, "HGETEX");
    "hpersist" = "public function hpersist(string $key, array $fields): RedisCluster|array|false" => |vm, args| hash_fields::call(vm, args, "HPERSIST");
    "hpexpire" = "public function hpexpire(string $key, int $ttl, array $fields, ?string $mode = NULL): RedisCluster|array|false" => |vm, args| hash_fields::call(vm, args, "HPEXPIRE");
    "hpexpireat" = "public function hpexpireat(string $key, int $mstime, array $fields, ?string $mode = NULL): RedisCluster|array|false" => |vm, args| hash_fields::call(vm, args, "HPEXPIREAT");
    "hpexpiretime" = "public function hpexpiretime(string $key, array $fields): RedisCluster|array|false" => |vm, args| hash_fields::call(vm, args, "HPEXPIRETIME");
    "hpttl" = "public function hpttl(string $key, array $fields): RedisCluster|array|false" => |vm, args| hash_fields::call(vm, args, "HPTTL");
    "hsetex" = "public function hsetex(string $key, array $fields, ?array $expiry = null): RedisCluster|int|false" => |vm, args| hash_fields::call(vm, args, "HSETEX");
    "httl" = "public function httl(string $key, array $fields): RedisCluster|array|false" => |vm, args| hash_fields::call(vm, args, "HTTL");
    "get" = "public function get(string $key): mixed" => |vm, args| commands::simple(vm, args, "GET", "k", Reply::Data);
    "getdel" = "public function getdel(string $key): mixed" => |vm, args| commands::simple(vm, args, "GETDEL", "k", Reply::Data);
    "getlasterror" = "public function getlasterror(): ?string" => |vm, _| property(vm, "getLastError");
    "getmode" = "public function getmode(): int" => |vm, _| property(vm, "getMode");
    "getoption" = "public function getoption(int $option): mixed" => get_option;
    "getrange" = "public function getrange(string $key, int $start, int $end): RedisCluster|string|false" => |vm, args| commands::simple(vm, args, "GETRANGE", "kss", Reply::Raw);
    "getset" = "public function getset(string $key, mixed $value): RedisCluster|string|bool" => |vm, args| commands::simple(vm, args, "GETSET", "kv", Reply::Data);
    "gettransferredbytes" = "public function gettransferredbytes(): array|false" => |vm, _| property(vm, "getTransferredBytes");
    "cleartransferredbytes" = "public function cleartransferredbytes(): void" => |vm, _| property(vm, "clearTransferredBytes");
    "hget" = "public function hget(string $key, string $member): mixed" => |vm, args| commands::simple(vm, args, "HGET", "ks", Reply::Data);
    "hgetall" = "public function hgetall(string $key): RedisCluster|array|false" => |vm, args| commands::simple(vm, args, "HGETALL", "k", Reply::Hash);
    "hkeys" = "public function hkeys(string $key): RedisCluster|array|false" => |vm, args| commands::simple(vm, args, "HKEYS", "k", Reply::Strings);
    "hlen" = "public function hlen(string $key): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "HLEN", "k", Reply::Count);
    "hstrlen" = "public function hstrlen(string $key, string $field): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "HSTRLEN", "ks", Reply::Count);
    "hvals" = "public function hvals(string $key): RedisCluster|array|false" => |vm, args| commands::simple(vm, args, "HVALS", "k", Reply::DataList);
    "info" = "public function info(array|string $key_or_address, string ...$sections): RedisCluster|array|false" => |vm, args| directed(vm, args, "INFO", Reply::Info);
    "incr" = "public function incr(string $key, int $by = 1): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "INCRBY", "ks", Reply::Count);
    "incrby" = "public function incrby(string $key, int $value): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "INCRBY", "ks", Reply::Count);
    "incrbyfloat" = "public function incrbyfloat(string $key, float $value): RedisCluster|float|false" => |vm, args| commands::simple(vm, args, "INCRBYFLOAT", "ks", Reply::Float);
    "lindex" = "public function lindex(string $key, int $index): mixed" => |vm, args| commands::simple(vm, args, "LINDEX", "ks", Reply::Data);
    "llen" = "public function llen(string $key): RedisCluster|int|bool" => |vm, args| commands::simple(vm, args, "LLEN", "k", Reply::Count);
    "lpop" = "public function lpop(string $key, int $count = 0): RedisCluster|array|string|bool" => |vm, args| commands::simple(vm, args, "LPOP", "ks", Reply::Data);
    "lpushx" = "public function lpushx(string $key, mixed $value): RedisCluster|int|bool" => |vm, args| commands::simple(vm, args, "LPUSHX", "kv", Reply::Count);
    "lrange" = "public function lrange(string $key, int $start, int $end): RedisCluster|array|false" => |vm, args| commands::simple(vm, args, "LRANGE", "kss", Reply::DataList);
    "lset" = "public function lset(string $key, int $index, mixed $value): RedisCluster|bool" => |vm, args| commands::simple(vm, args, "LSET", "ksv", Reply::Status);
    "ltrim" = "public function ltrim(string $key, int $start, int $end): RedisCluster|bool" => |vm, args| commands::simple(vm, args, "LTRIM", "kss", Reply::Status);
    "mget" = "public function mget(array $keys): RedisCluster|array|false" => |vm, args| commands::simple(vm, args, "MGET", "K", Reply::DataList);
    "mset" = "public function mset(array $key_values): RedisCluster|bool" => |vm, args| commands::dispatch(vm, args, "MSET");
    "msetnx" = "public function msetnx(array $key_values): RedisCluster|array|false" => |vm, args| commands::dispatch(vm, args, "MSETNX");
    "persist" = "public function persist(string $key): RedisCluster|bool" => |vm, args| commands::simple(vm, args, "PERSIST", "k", Reply::Bool);
    "pexpire" = "public function pexpire(string $key, int $timeout, ?string $mode = null): RedisCluster|bool" => |vm, args| commands::simple(vm, args, "PEXPIRE", "kss", Reply::Bool);
    "pexpireat" = "public function pexpireat(string $key, int $timestamp, ?string $mode = null): RedisCluster|bool" => |vm, args| commands::simple(vm, args, "PEXPIREAT", "kss", Reply::Bool);
    "pfadd" = "public function pfadd(string $key, array $elements): RedisCluster|bool" => |vm, args| commands::simple(vm, args, "PFADD", "kV", Reply::Bool);
    "pfcount" = "public function pfcount(string $key): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "PFCOUNT", "k", Reply::Count);
    "pfmerge" = "public function pfmerge(string $key, array $keys): RedisCluster|bool" => |vm, args| commands::simple(vm, args, "PFMERGE", "kK", Reply::Status);
    "ping" = "public function ping(array|string $key_or_address, ?string $message = null): mixed" => |vm, args| directed(vm, args, "PING", if has_arg(args, 1) { Reply::Raw } else { Reply::Status });
    "psetex" = "public function psetex(string $key, int $timeout, string $value): RedisCluster|bool" => |vm, args| commands::simple(vm, args, "PSETEX", "ksv", Reply::Status);
    "pttl" = "public function pttl(string $key): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "PTTL", "k", Reply::Count);
    "rawcommand" = "public function rawcommand(array|string $key_or_address, string $command, mixed ...$args): mixed" => |vm, args| directed(vm, args, "RAWCOMMAND", Reply::Raw);
    "rename" = "public function rename(string $key_src, string $key_dst): RedisCluster|bool" => |vm, args| commands::simple(vm, args, "RENAME", "kk", Reply::Status);
    "renamenx" = "public function renamenx(string $key, string $newkey): RedisCluster|bool" => |vm, args| commands::simple(vm, args, "RENAMENX", "kk", Reply::Bool);
    "rpop" = "public function rpop(string $key, int $count = 0): RedisCluster|array|string|bool" => |vm, args| commands::simple(vm, args, "RPOP", "ks", Reply::Data);
    "rpoplpush" = "public function rpoplpush(string $src, string $dst): RedisCluster|bool|string" => |vm, args| commands::simple(vm, args, "RPOPLPUSH", "kk", Reply::Data);
    "rpush" = "public function rpush(string $key, mixed ...$elements): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "RPUSH", "kV", Reply::Count);
    "rpushx" = "public function rpushx(string $key, string $value): RedisCluster|int|bool" => |vm, args| commands::simple(vm, args, "RPUSHX", "kv", Reply::Count);
    "sadd" = "public function sadd(string $key, mixed $value, mixed ...$other_values): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "SADD", "kV", Reply::Count);
    "saddarray" = "public function saddarray(string $key, array $values): RedisCluster|bool|int" => |vm, args| commands::dispatch(vm, args, "SADDARRAY");
    "scan" = "public function scan(null|int|string &$iterator, string|array $key_or_address, ?string $pattern = null, int $count = 0): bool|array" => |vm, args| commands::scan(vm, args, "SCAN");
    "scard" = "public function scard(string $key): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "SCARD", "k", Reply::Count);
    "sdiff" = "public function sdiff(string $key, string ...$other_keys): RedisCluster|array|false" => |vm, args| commands::simple(vm, args, "SDIFF", "K", Reply::DataList);
    "sdiffstore" = "public function sdiffstore(string $dst, string $key, string ...$other_keys): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "SDIFFSTORE", "kK", Reply::Count);
    "set" = "public function set(string $key, mixed $value, mixed $options = null): RedisCluster|string|bool" => |vm, args| commands::dispatch(vm, args, "SET");
    "setbit" = "public function setbit(string $key, int $offset, bool $onoff): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "SETBIT", "ksb", Reply::Count);
    "setex" = "public function setex(string $key, int $expire, mixed $value): RedisCluster|bool" => |vm, args| commands::simple(vm, args, "SETEX", "ksv", Reply::Status);
    "setnx" = "public function setnx(string $key, mixed $value): RedisCluster|bool" => |vm, args| commands::simple(vm, args, "SETNX", "kv", Reply::Bool);
    "setoption" = "public function setoption(int $option, mixed $value): bool" => set_option;
    "setrange" = "public function setrange(string $key, int $offset, string $value): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "SETRANGE", "kss", Reply::Count);
    "sinter" = "public function sinter(array|string $key, string ...$other_keys): RedisCluster|array|false" => |vm, args| commands::simple(vm, args, "SINTER", "K", Reply::DataList);
    "sinterstore" = "public function sinterstore(array|string $key, string ...$other_keys): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "SINTERSTORE", "K", Reply::Count);
    "sismember" = "public function sismember(string $key, mixed $value): RedisCluster|bool" => |vm, args| commands::simple(vm, args, "SISMEMBER", "kv", Reply::Bool);
    "smembers" = "public function smembers(string $key): RedisCluster|array|false" => |vm, args| commands::simple(vm, args, "SMEMBERS", "k", Reply::DataList);
    "smismember" = "public function smismember(string $key, string $member, string ...$other_members): RedisCluster|array|false" => |vm, args| commands::simple(vm, args, "SMISMEMBER", "kV", Reply::Strings);
    "smove" = "public function smove(string $src, string $dst, string $member): RedisCluster|bool" => |vm, args| commands::simple(vm, args, "SMOVE", "kkv", Reply::Bool);
    "spop" = "public function spop(string $key, int $count = 0): RedisCluster|string|array|false" => |vm, args| commands::simple(vm, args, "SPOP", "ks", Reply::Data);
    "srandmember" = "public function srandmember(string $key, int $count = 0): RedisCluster|string|array|false" => |vm, args| commands::simple(vm, args, "SRANDMEMBER", "ks", Reply::Data);
    "srem" = "public function srem(string $key, mixed $value, mixed ...$other_values): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "SREM", "kV", Reply::Count);
    "sscan" = "public function sscan(string $key, null|int|string &$iterator, ?string $pattern = null, int $count = 0): array|false" => |vm, args| commands::scan(vm, args, "SSCAN");
    "strlen" = "public function strlen(string $key): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "STRLEN", "k", Reply::Count);
    "sunion" = "public function sunion(string $key, string ...$other_keys): RedisCluster|array|bool" => |vm, args| commands::simple(vm, args, "SUNION", "K", Reply::DataList);
    "sunionstore" = "public function sunionstore(string $dst, string $key, string ...$other_keys): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "SUNIONSTORE", "kK", Reply::Count);
    "time" = "public function time(array|string $key_or_address): RedisCluster|array|bool" => |vm, args| directed(vm, args, "TIME", Reply::Strings);
    "touch" = "public function touch(mixed $key, mixed ...$other_keys): RedisCluster|int|bool" => |vm, args| commands::simple(vm, args, "TOUCH", "K", Reply::Count);
    "ttl" = "public function ttl(string $key): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "TTL", "k", Reply::Count);
    "type" = "public function type(string $key): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "TYPE", "k", Reply::Type);
    "unlink" = "public function unlink(array|string $key, string ...$other_keys): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "UNLINK", "K", Reply::Count);
    "xack" = "public function xack(string $key, string $group, array $ids): RedisCluster|int|false" => |vm, args| streams::call(vm, args, "XACK");
    "xadd" = "public function xadd(string $key, string $id, array $values, int $maxlen = 0, bool $approx = false): RedisCluster|string|false" => |vm, args| streams::call(vm, args, "XADD");
    "xautoclaim" = "public function xautoclaim(string $key, string $group, string $consumer, int $min_idle, string $start, int $count = -1, bool $justid = false): RedisCluster|bool|array" => |vm, args| streams::call(vm, args, "XAUTOCLAIM");
    "xclaim" = "public function xclaim(string $key, string $group, string $consumer, int $min_iddle, array $ids, array $options): RedisCluster|string|array|false" => |vm, args| streams::call(vm, args, "XCLAIM");
    "xgroup" = "public function xgroup(string $operation, ?string $key = null, ?string $group = null, ?string $id_or_consumer = null, bool $mkstream = false, int $entries_read = -2): mixed" => |vm, args| streams::call(vm, args, "XGROUP");
    "xinfo" = "public function xinfo(string $operation, ?string $arg1 = null, ?string $arg2 = null, int $count = -1): mixed" => |vm, args| streams::call(vm, args, "XINFO");
    "xpending" = "public function xpending(string $key, string $group, ?string $start = null, ?string $end = null, int $count = -1, ?string $consumer = null): RedisCluster|array|false" => |vm, args| streams::call(vm, args, "XPENDING");
    "xrange" = "public function xrange(string $key, string $start, string $end, int $count = -1): RedisCluster|bool|array" => |vm, args| streams::call(vm, args, "XRANGE");
    "xread" = "public function xread(array $streams, int $count = -1, int $block = -1): RedisCluster|bool|array" => |vm, args| streams::call(vm, args, "XREAD");
    "xreadgroup" = "public function xreadgroup(string $group, string $consumer, array $streams, int $count = 1, int $block = 1): RedisCluster|bool|array" => |vm, args| streams::call(vm, args, "XREADGROUP");
    "xrevrange" = "public function xrevrange(string $key, string $start, string $end, int $count = -1): RedisCluster|bool|array" => |vm, args| streams::call(vm, args, "XREVRANGE");
    "xtrim" = "public function xtrim(string $key, int $maxlen, bool $approx = false, bool $minid = false, int $limit = -1): RedisCluster|int|false" => |vm, args| streams::call(vm, args, "XTRIM");
    "xdel" = "public function xdel(string $key, array $ids): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "XDEL", "kS", Reply::Count);
    "xlen" = "public function xlen(string $key): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "XLEN", "k", Reply::Count);
    "zadd" = "public function zadd(string $key, array|float $score_or_options, mixed ...$more_scores_and_mems): RedisCluster|int|float|false" => |vm, args| commands::dispatch(vm, args, "ZADD");
    "zcard" = "public function zcard(string $key): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "ZCARD", "k", Reply::Count);
    "zcount" = "public function zcount(string $key, string $start, string $end): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "ZCOUNT", "kss", Reply::Count);
    "zdiff" = "public function zdiff(array $keys, ?array $options = null): RedisCluster|array|false" => |vm, args| commands::dispatch(vm, args, "ZDIFF");
    "zdiffstore" = "public function zdiffstore(string $dst, array $keys): RedisCluster|int|false" => |vm, args| commands::dispatch(vm, args, "ZDIFFSTORE");
    "zincrby" = "public function zincrby(string $key, float $value, string $member): RedisCluster|float|false" => |vm, args| commands::simple(vm, args, "ZINCRBY", "ksv", Reply::Float);
    // phpredis 6.3.0 swaps these two non-STORE wire commands.
    "zinter" = "public function zinter(array $keys, ?array $weights = null, ?array $options = null): RedisCluster|array|false" => |vm, args| commands::dispatch(vm, args, "ZUNION");
    "zinterstore" = "public function zinterstore(string $dst, array $keys, ?array $weights = null, ?string $aggregate = null): RedisCluster|int|false" => |vm, args| commands::dispatch(vm, args, "ZINTERSTORE");
    "zlexcount" = "public function zlexcount(string $key, string $min, string $max): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "ZLEXCOUNT", "kss", Reply::Count);
    "zmscore" = "public function zmscore(string $key, mixed $member, mixed ...$other_members): Redis|array|false" => |vm, args| commands::simple(vm, args, "ZMSCORE", "kV", Reply::Floats);
    "zpopmax" = "public function zpopmax(string $key, ?int $value = null): RedisCluster|bool|array" => |vm, args| commands::simple(vm, args, "ZPOPMAX", "ks", Reply::Scores);
    "zpopmin" = "public function zpopmin(string $key, ?int $value = null): RedisCluster|bool|array" => |vm, args| commands::simple(vm, args, "ZPOPMIN", "ks", Reply::Scores);
    "zrange" = "public function zrange(string $key, mixed $start, mixed $end, array|bool|null $options = null): RedisCluster|array|bool" => |vm, args| commands::dispatch(vm, args, "ZRANGE");
    "zrangebylex" = "public function zrangebylex(string $key, string $min, string $max, int $offset = -1, int $count = -1): RedisCluster|array|false" => |vm, args| commands::dispatch(vm, args, "ZRANGEBYLEX");
    "zrangebyscore" = "public function zrangebyscore(string $key, string $start, string $end, array $options = []): RedisCluster|array|false" => |vm, args| commands::dispatch(vm, args, "ZRANGEBYSCORE");
    "zrank" = "public function zrank(string $key, mixed $member): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "ZRANK", "kv", Reply::Count);
    "zrem" = "public function zrem(string $key, string $value, string ...$other_values): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "ZREM", "kV", Reply::Count);
    "zremrangebylex" = "public function zremrangebylex(string $key, string $min, string $max): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "ZREMRANGEBYLEX", "kss", Reply::Count);
    "zremrangebyrank" = "public function zremrangebyrank(string $key, string $min, string $max): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "ZREMRANGEBYRANK", "kss", Reply::Count);
    "zremrangebyscore" = "public function zremrangebyscore(string $key, string $min, string $max): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "ZREMRANGEBYSCORE", "kss", Reply::Count);
    "zrevrange" = "public function zrevrange(string $key, string $min, string $max, ?array $options = null): RedisCluster|bool|array" => |vm, args| commands::dispatch(vm, args, "ZREVRANGE");
    "zrevrangebyscore" = "public function zrevrangebyscore(string $key, string $min, string $max, ?array $options = null): RedisCluster|bool|array" => |vm, args| commands::dispatch(vm, args, "ZREVRANGEBYSCORE");
    "zrevrank" = "public function zrevrank(string $key, mixed $member): RedisCluster|int|false" => |vm, args| commands::simple(vm, args, "ZREVRANK", "kv", Reply::Count);
    "zscan" = "public function zscan(string $key, null|int|string &$iterator, ?string $pattern = null, int $count = 0): RedisCluster|bool|array" => |vm, args| commands::scan(vm, args, "ZSCAN");
    "zscore" = "public function zscore(string $key, mixed $member): RedisCluster|float|false" => |vm, args| commands::simple(vm, args, "ZSCORE", "kv", Reply::Float);
    // phpredis 6.3.0 swaps these two non-STORE wire commands.
    "zunion" = "public function zunion(array $keys, ?array $weights = null, ?array $options = null): RedisCluster|array|false" => |vm, args| commands::dispatch(vm, args, "ZINTER");
    "zunionstore" = "public function zunionstore(string $dst, array $keys, ?array $weights = null, ?string $aggregate = null): RedisCluster|int|false" => |vm, args| commands::dispatch(vm, args, "ZUNIONSTORE");
}
