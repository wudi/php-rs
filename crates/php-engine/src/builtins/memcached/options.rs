//! Options, constants, result codes, and connection string parsing for `ext-memcached`.

use std::time::Duration;

/// `Memcached::OPT_*` option identifiers matching upstream `php-memcached` and `libmemcached`.
pub const OPT_COMPRESSION: i64 = -1001;
pub const OPT_COMPRESSION_TYPE: i64 = -1004;
pub const OPT_PREFIX_KEY: i64 = -1002;
pub const OPT_SERIALIZER: i64 = -1003;
pub const OPT_USER_FLAGS: i64 = -1006;
pub const OPT_STORE_RETRY_COUNT: i64 = -1005;

pub const OPT_HASH: i64 = 2;
pub const OPT_DISTRIBUTION: i64 = 9;
pub const OPT_LIBKETAMA_COMPATIBLE: i64 = 16;
pub const OPT_LIBKETAMA_HASH: i64 = 17;
pub const OPT_TCP_KEEPALIVE: i64 = 32;
pub const OPT_BUFFER_WRITES: i64 = 10;
pub const OPT_BINARY_PROTOCOL: i64 = 18;
pub const OPT_NO_BLOCK: i64 = 0;
pub const OPT_TCP_NODELAY: i64 = 1;
pub const OPT_SOCKET_SEND_SIZE: i64 = 4;
pub const OPT_SOCKET_RECV_SIZE: i64 = 5;
pub const OPT_CONNECT_TIMEOUT: i64 = 14;
pub const OPT_RETRY_TIMEOUT: i64 = 15;
pub const OPT_DEAD_TIMEOUT: i64 = 36;
pub const OPT_SEND_TIMEOUT: i64 = 19;
pub const OPT_RECV_TIMEOUT: i64 = 20;
pub const OPT_POLL_TIMEOUT: i64 = 8;
pub const OPT_CACHE_LOOKUPS: i64 = 6;
pub const OPT_SERVER_FAILURE_LIMIT: i64 = 21;
pub const OPT_SERVER_TIMEOUT_LIMIT: i64 = 37;
pub const OPT_AUTO_EJECT_HOSTS: i64 = 28;
pub const OPT_HASH_WITH_PREFIX_KEY: i64 = 25;
pub const OPT_NOREPLY: i64 = 26;
pub const OPT_SORT_HOSTS: i64 = 12;
pub const OPT_VERIFY_KEY: i64 = 13;
pub const OPT_USE_UDP: i64 = 27;
pub const OPT_NUMBER_OF_REPLICAS: i64 = 29;
pub const OPT_RANDOMIZE_REPLICA_READ: i64 = 30;
pub const OPT_REMOVE_FAILED_SERVERS: i64 = 35;

/// `Memcached::HASH_*` constants.
pub const HASH_DEFAULT: i64 = 0;
pub const HASH_MD5: i64 = 1;
pub const HASH_CRC: i64 = 2;
pub const HASH_FNV1_64: i64 = 3;
pub const HASH_FNV1A_64: i64 = 4;
pub const HASH_FNV1_32: i64 = 5;
pub const HASH_FNV1A_32: i64 = 6;
pub const HASH_HSIEH: i64 = 7;
pub const HASH_MURMUR: i64 = 8;

/// `Memcached::DISTRIBUTION_*` constants.
pub const DISTRIBUTION_MODULA: i64 = 0;
pub const DISTRIBUTION_CONSISTENT: i64 = 1;
pub const DISTRIBUTION_VIRTUAL_BUCKET: i64 = 6;

/// `Memcached::SERIALIZER_*` constants.
pub const SERIALIZER_PHP: i64 = 1;
pub const SERIALIZER_IGBINARY: i64 = 2;
pub const SERIALIZER_JSON: i64 = 3;
pub const SERIALIZER_JSON_ARRAY: i64 = 4;
pub const SERIALIZER_MSGPACK: i64 = 5;

/// `Memcached::COMPRESSION_*` constants.
pub const COMPRESSION_FASTLZ: i64 = 1;
pub const COMPRESSION_ZLIB: i64 = 2;

/// `Memcached::GET_*` flags.
pub const GET_PRESERVE_ORDER: i64 = 1;
pub const GET_EXTENDED: i64 = 2;

/// `libmemcached` / `php-memcached` result codes (`Memcached::RES_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i64)]
pub enum ResultCode {
    Success = 0,
    Failure = 1,
    HostLookupFailure = 2,
    ConnectionFailure = 3,
    UnknownReadFailure = 7,
    ProtocolError = 8,
    ClientError = 9,
    ServerError = 10,
    DataExists = 12,
    NotStored = 14,
    NotFound = 16,
    NoServers = 20,
    End = 21,
    Buffered = 32,
    Timeout = 31,
    BadKeyProvided = 33,
    ConnectionSocketCreateFailure = 11,
    PayloadFailure = -1001,
    InvalidArguments = 38,
    ServerMarkedDead = 35,
    E2Big = 37,
    AuthFailure = 41,
    AuthContinue = 42,
    ServerMemoryAllocationFailure = 48,
}

impl ResultCode {
    pub const fn code(self) -> i64 {
        self as i64
    }

    pub const fn message(self) -> &'static str {
        match self {
            Self::Success => "SUCCESS",
            Self::Failure => "FAILURE",
            Self::HostLookupFailure => "HOSTNAME LOOKUP FAILURE",
            Self::ConnectionFailure => "CONNECTION FAILURE",
            Self::UnknownReadFailure => "UNKNOWN READ FAILURE",
            Self::ProtocolError => "PROTOCOL ERROR",
            Self::ClientError => "CLIENT ERROR",
            Self::ServerError => "SERVER ERROR",
            Self::ConnectionSocketCreateFailure => "CONNECTION SOCKET CREATE FAILURE",
            Self::DataExists => "DATA EXISTS",
            Self::NotStored => "NOT STORED",
            Self::NotFound => "NOT FOUND",
            Self::NoServers => "NO SERVERS DEFINED",
            Self::End => "END",
            Self::Timeout => "CONNECTION TIMED OUT",
            Self::Buffered => "ACTION QUEUED",
            Self::BadKeyProvided => "BAD KEY PROVIDED",
            Self::ServerMarkedDead => "SERVER IS MARKED DEAD",
            Self::E2Big => "ITEM TOO BIG",
            Self::InvalidArguments => "INVALID ARGUMENTS",
            Self::AuthFailure => "AUTHENTICATION FAILURE",
            Self::AuthContinue => "AUTHENTICATION CONTINUE",
            Self::ServerMemoryAllocationFailure => "SERVER MEMORY ALLOCATION FAILURE",
            Self::PayloadFailure => "PAYLOAD FAILURE",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HashAlgo {
    Default,
    Md5,
    Crc,
    Fnv1_64,
    Fnv1a64,
    Fnv1_32,
    Fnv1a32,
    Hsieh,
    Murmur,
}

impl HashAlgo {
    pub fn from_const(v: i64) -> Option<Self> {
        match v {
            HASH_DEFAULT => Some(Self::Default),
            HASH_MD5 => Some(Self::Md5),
            HASH_CRC => Some(Self::Crc),
            HASH_FNV1_64 => Some(Self::Fnv1_64),
            HASH_FNV1A_64 => Some(Self::Fnv1a64),
            HASH_FNV1_32 => Some(Self::Fnv1_32),
            HASH_FNV1A_32 => Some(Self::Fnv1a32),
            HASH_HSIEH => Some(Self::Hsieh),
            HASH_MURMUR => Some(Self::Murmur),
            _ => None,
        }
    }

    pub const fn to_const(self) -> i64 {
        match self {
            Self::Default => HASH_DEFAULT,
            Self::Md5 => HASH_MD5,
            Self::Crc => HASH_CRC,
            Self::Fnv1_64 => HASH_FNV1_64,
            Self::Fnv1a64 => HASH_FNV1A_64,
            Self::Fnv1_32 => HASH_FNV1_32,
            Self::Fnv1a32 => HASH_FNV1A_32,
            Self::Hsieh => HASH_HSIEH,
            Self::Murmur => HASH_MURMUR,
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "default" => Some(Self::Default),
            "md5" => Some(Self::Md5),
            "crc" => Some(Self::Crc),
            "fnv1_64" => Some(Self::Fnv1_64),
            "fnv1a_64" => Some(Self::Fnv1a64),
            "fnv1_32" => Some(Self::Fnv1_32),
            "fnv1a_32" => Some(Self::Fnv1a32),
            "hsieh" => Some(Self::Hsieh),
            "murmur" => Some(Self::Murmur),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Distribution {
    Modula,
    Consistent,
    ConsistentWeighted,
    VirtualBucket,
}

impl Distribution {
    pub const fn to_const(self) -> i64 {
        match self {
            Self::Modula => DISTRIBUTION_MODULA,
            Self::Consistent | Self::ConsistentWeighted => DISTRIBUTION_CONSISTENT,
            Self::VirtualBucket => DISTRIBUTION_VIRTUAL_BUCKET,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Serializer {
    Php,
    Igbinary,
    Json,
    JsonArray,
    Msgpack,
}

impl Serializer {
    pub fn from_const(v: i64) -> Option<Self> {
        match v {
            SERIALIZER_PHP => Some(Self::Php),
            SERIALIZER_IGBINARY => Some(Self::Igbinary),
            SERIALIZER_JSON => Some(Self::Json),
            SERIALIZER_JSON_ARRAY => Some(Self::JsonArray),
            SERIALIZER_MSGPACK => Some(Self::Msgpack),
            _ => None,
        }
    }

    pub const fn to_const(self) -> i64 {
        match self {
            Self::Php => SERIALIZER_PHP,
            Self::Igbinary => SERIALIZER_IGBINARY,
            Self::Json => SERIALIZER_JSON,
            Self::JsonArray => SERIALIZER_JSON_ARRAY,
            Self::Msgpack => SERIALIZER_MSGPACK,
        }
    }

    pub fn from_ini(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "igbinary" => Self::Igbinary,
            "json" => Self::Json,
            "json_array" => Self::JsonArray,
            "msgpack" => Self::Msgpack,
            _ => Self::Php,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompressionType {
    Fastlz,
    Zlib,
}

impl CompressionType {
    pub fn from_const(v: i64) -> Option<Self> {
        match v {
            COMPRESSION_FASTLZ => Some(Self::Fastlz),
            COMPRESSION_ZLIB => Some(Self::Zlib),
            _ => None,
        }
    }

    pub const fn to_const(self) -> i64 {
        match self {
            Self::Fastlz => COMPRESSION_FASTLZ,
            Self::Zlib => COMPRESSION_ZLIB,
        }
    }

    pub fn from_ini(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "zlib" => Self::Zlib,
            _ => Self::Fastlz,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    pub compression: bool,
    pub compression_type: CompressionType,
    pub compression_threshold: usize,
    pub compression_factor: f64,
    pub serializer: Serializer,
    pub prefix_key: Vec<u8>,
    pub user_flags: u32,
    pub store_retry_count: i64,
    pub hash: HashAlgo,
    pub distribution: Distribution,
    pub libketama_compatible: bool,
    pub binary_protocol: bool,
    pub buffer_writes: bool,
    pub no_block: bool,
    pub tcp_nodelay: bool,
    pub tcp_keepalive: bool,
    pub socket_send_size: i64,
    pub socket_recv_size: i64,
    pub connect_timeout_ms: i64,
    pub retry_timeout_s: i64,
    pub dead_timeout_s: i64,
    pub send_timeout_us: i64,
    pub recv_timeout_us: i64,
    pub poll_timeout_ms: i64,
    pub cache_lookups: bool,
    pub server_failure_limit: i64,
    pub server_timeout_limit: i64,
    pub auto_eject_hosts: bool,
    pub hash_with_prefix_key: bool,
    pub noreply: bool,
    pub sort_hosts: bool,
    pub verify_key: bool,
    pub use_udp: bool,
    pub number_of_replicas: u32,
    pub randomize_replica_read: bool,
    pub remove_failed_servers: bool,
    pub item_size_limit: usize,
    pub encoding_key: Option<Vec<u8>>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            compression: true,
            compression_type: CompressionType::Fastlz,
            compression_threshold: 2000,
            compression_factor: 1.3,
            serializer: Serializer::Php,
            prefix_key: Vec::new(),
            user_flags: 0,
            store_retry_count: 2,
            hash: HashAlgo::Default,
            distribution: Distribution::Modula,
            libketama_compatible: false,
            binary_protocol: false,
            buffer_writes: false,
            no_block: false,
            tcp_nodelay: false,
            tcp_keepalive: false,
            socket_send_size: -1,
            socket_recv_size: -1,
            connect_timeout_ms: 4000,
            retry_timeout_s: 2,
            dead_timeout_s: 0,
            send_timeout_us: 0,
            recv_timeout_us: 0,
            poll_timeout_ms: 1000,
            cache_lookups: false,
            server_failure_limit: 0,
            server_timeout_limit: 0,
            auto_eject_hosts: false,
            hash_with_prefix_key: true,
            noreply: false,
            sort_hosts: false,
            verify_key: false,
            use_udp: false,
            number_of_replicas: 0,
            randomize_replica_read: false,
            remove_failed_servers: false,
            item_size_limit: 0,
            encoding_key: None,
        }
    }
}

impl Options {
    pub fn connect_timeout(&self) -> Option<Duration> {
        if self.connect_timeout_ms > 0 {
            Some(Duration::from_millis(self.connect_timeout_ms as u64))
        } else {
            None
        }
    }

    pub fn send_timeout(&self) -> Option<Duration> {
        if self.send_timeout_us > 0 {
            Some(Duration::from_micros(self.send_timeout_us as u64))
        } else {
            None
        }
    }

    pub fn recv_timeout(&self) -> Option<Duration> {
        if self.recv_timeout_us > 0 {
            Some(Duration::from_micros(self.recv_timeout_us as u64))
        } else {
            None
        }
    }

    pub fn apply_libketama_compatible(&mut self, enable: bool) {
        self.libketama_compatible = enable;
        if enable {
            self.distribution = Distribution::ConsistentWeighted;
            self.hash = HashAlgo::Md5;
        }
    }
}

/// Parsed server specification from a connection string or `session.save_path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedServer {
    pub host: String,
    pub port: u16,
    pub weight: u32,
}

/// Parse a `libmemcached`-style connection string (e.g. `--SERVER=127.0.0.1:11211/?1 --BINARY-PROTOCOL`).
pub fn parse_connection_str(conn: &str, opts: &mut Options) -> Result<Vec<ParsedServer>, String> {
    let mut servers = Vec::new();
    for raw in conn.split_whitespace() {
        let token = raw.trim();
        if token.is_empty() {
            continue;
        }
        if let Some(rest) = token.strip_prefix("--") {
            let (key, val) = match rest.split_once('=') {
                Some((k, v)) => (k.to_ascii_uppercase(), Some(v)),
                None => (rest.to_ascii_uppercase(), None),
            };
            match key.as_str() {
                "SERVER" => {
                    let Some(spec) = val else {
                        return Err("Missing value for --SERVER".into());
                    };
                    servers.push(parse_server_spec(spec)?);
                }
                "SOCKET" => {
                    let Some(spec) = val else {
                        return Err("Missing value for --SOCKET".into());
                    };
                    let (path, weight) = parse_weight_suffix(spec);
                    servers.push(ParsedServer {
                        host: path.to_string(),
                        port: 0,
                        weight,
                    });
                }
                "BINARY-PROTOCOL" => opts.binary_protocol = true,
                "BUFFER-REQUESTS" => opts.buffer_writes = true,
                "NOREPLY" => opts.noreply = true,
                "NO-BLOCK" => opts.no_block = true,
                "TCP-NODELAY" => opts.tcp_nodelay = true,
                "TCP-KEEPALIVE" => opts.tcp_keepalive = true,
                "SORT-HOSTS" => opts.sort_hosts = true,
                "VERIFY-KEY" => opts.verify_key = true,
                "USE-UDP" => opts.use_udp = true,
                "RANDOMIZE-REPLICA-READ" => opts.randomize_replica_read = true,
                "REMOVE_FAILED_SERVERS" | "REMOVE-FAILED-SERVERS" => {
                    opts.remove_failed_servers = true;
                    opts.auto_eject_hosts = true;
                }
                "HASH-WITH-NAMESPACE" => opts.hash_with_prefix_key = true,
                "NAMESPACE" => {
                    if let Some(v) = val {
                        opts.prefix_key = v.as_bytes().to_vec();
                    }
                }
                "HASH" => {
                    if let Some(v) = val {
                        opts.hash = HashAlgo::from_name(v)
                            .ok_or_else(|| format!("Unknown hash algorithm: {v}"))?;
                    }
                }
                "DISTRIBUTION" => {
                    if let Some(v) = val {
                        match v.to_ascii_lowercase().as_str() {
                            "modula" => opts.distribution = Distribution::Modula,
                            "consistent" | "consistent,ketama" => {
                                opts.distribution = Distribution::Consistent;
                                opts.hash = HashAlgo::Md5;
                            }
                            "consistent,ketama_weighted" | "ketama_weighted" => {
                                opts.apply_libketama_compatible(true);
                            }
                            "virtual_bucket" => opts.distribution = Distribution::VirtualBucket,
                            _ => return Err(format!("Unknown distribution: {v}")),
                        }
                    }
                }
                "CONNECT-TIMEOUT" => {
                    if let Some(v) = val
                        && let Ok(ms) = v.parse::<i64>()
                    {
                        opts.connect_timeout_ms = ms;
                    }
                }
                "RETRY-TIMEOUT" => {
                    if let Some(v) = val
                        && let Ok(s) = v.parse::<i64>()
                    {
                        opts.retry_timeout_s = s;
                    }
                }
                "DEAD-TIMEOUT" => {
                    if let Some(v) = val
                        && let Ok(s) = v.parse::<i64>()
                    {
                        opts.dead_timeout_s = s;
                    }
                }
                "POLL-TIMEOUT" => {
                    if let Some(v) = val
                        && let Ok(ms) = v.parse::<i64>()
                    {
                        opts.poll_timeout_ms = ms;
                    }
                }
                "SERVER-FAILURE-LIMIT" => {
                    if let Some(v) = val
                        && let Ok(n) = v.parse::<i64>()
                    {
                        opts.server_failure_limit = n;
                    }
                }
                "NUMBER-OF-REPLICAS" => {
                    if let Some(v) = val
                        && let Ok(n) = v.parse::<u32>()
                    {
                        opts.number_of_replicas = n;
                    }
                }
                "POOL-MIN" | "POOL-MAX" | "SUPPORT-CAS" => {
                    // Accepted for compatibility with libmemcached config strings.
                }
                _ => {
                    return Err(format!("Unknown configuration option: --{key}"));
                }
            }
        }
    }
    Ok(servers)
}

fn parse_weight_suffix(spec: &str) -> (&str, u32) {
    if let Some((addr, w)) = spec.rsplit_once("/?") {
        let weight = w.parse::<u32>().unwrap_or(0);
        (addr, weight)
    } else {
        (spec, 0)
    }
}

pub fn parse_server_spec(spec: &str) -> Result<ParsedServer, String> {
    let (addr, weight_from_query) = parse_weight_suffix(spec.trim());
    let addr = addr.trim();
    if addr.is_empty() {
        return Err("Empty server specification".into());
    }
    if addr.starts_with('/') {
        // Unix domain socket path, optionally with `:weight`
        return Ok(ParsedServer {
            host: addr.to_string(),
            port: 0,
            weight: weight_from_query,
        });
    }
    // IPv6 bracketed `[::1]:11211` or `[::1]:11211:weight`
    if let Some(rest) = addr.strip_prefix('[') {
        if let Some((host, after)) = rest.split_once(']') {
            let after = after.strip_prefix(':').unwrap_or(after);
            if after.is_empty() {
                return Ok(ParsedServer {
                    host: host.to_string(),
                    port: 11211,
                    weight: weight_from_query,
                });
            }
            let mut parts = after.split(':');
            let port = parts
                .next()
                .and_then(|p| p.parse::<u16>().ok())
                .unwrap_or(11211);
            let weight = parts
                .next()
                .and_then(|w| w.parse::<u32>().ok())
                .unwrap_or(weight_from_query);
            return Ok(ParsedServer {
                host: host.to_string(),
                port,
                weight,
            });
        }
        return Err(format!("Malformed IPv6 address: {addr}"));
    }

    let parts: Vec<&str> = addr.split(':').collect();
    match parts.len() {
        1 => Ok(ParsedServer {
            host: parts[0].to_string(),
            port: 11211,
            weight: weight_from_query,
        }),
        2 => {
            let port = parts[1]
                .parse::<u16>()
                .map_err(|_| format!("Invalid port in server spec: {addr}"))?;
            Ok(ParsedServer {
                host: parts[0].to_string(),
                port,
                weight: weight_from_query,
            })
        }
        3 => {
            let port = parts[1]
                .parse::<u16>()
                .map_err(|_| format!("Invalid port in server spec: {addr}"))?;
            let weight = parts[2]
                .parse::<u32>()
                .map_err(|_| format!("Invalid weight in server spec: {addr}"))?;
            Ok(ParsedServer {
                host: parts[0].to_string(),
                port,
                weight,
            })
        }
        _ => Err(format!("Invalid server spec: {addr}")),
    }
}
