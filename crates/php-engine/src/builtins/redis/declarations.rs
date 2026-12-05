//! Native signatures and dispatch for the supported phpredis 6.3.0 methods.

use crate::extension::{ClassDefinition, NativeClassHandlers};

use super::commands::Reply;
use super::*;

macro_rules! redis_methods {
    ($($name:literal = $signature:literal => $handler:expr;)*) => {
        static HANDLERS: NativeClassHandlers = NativeClassHandlers {
            create: Some(create),
            ..NativeClassHandlers::new("redis", &[$(($name, $handler)),*])
        };
        static EXCEPTION: NativeClassHandlers = NativeClassHandlers::new("redisexception", &[]);
        pub(super) static CLASSES: &[ClassDefinition] = &[
            ClassDefinition {
                name: "Redis",
                declaration: concat!(
                    "/** @not-serializable */ class Redis {",
                    redis_constants!(),
                    $($signature, " {}",)*
                    "}"
                ),
                handlers: &HANDLERS,
                clone: None,
            },
            shard::CLASS,
            cluster::CLASS,
            cluster::EXCEPTION_CLASS,
            sentinel::CLASS,
            ClassDefinition {
                name: "RedisException",
                declaration: "class RedisException extends RuntimeException {}",
                handlers: &EXCEPTION,
                clone: None,
            },
        ];
    };
}

#[cfg(feature = "ext-redis-lzf")]
macro_rules! lzf_constants {
    () => {
        "public const COMPRESSION_LZF = 1;"
    };
}
#[cfg(not(feature = "ext-redis-lzf"))]
macro_rules! lzf_constants {
    () => {
        ""
    };
}

#[cfg(feature = "ext-redis-lz4")]
macro_rules! lz4_constants {
    () => {
        "public const COMPRESSION_LZ4 = 3;"
    };
}
#[cfg(not(feature = "ext-redis-lz4"))]
macro_rules! lz4_constants {
    () => {
        ""
    };
}

#[cfg(feature = "ext-redis-zstd")]
macro_rules! zstd_constants { () => { "public const COMPRESSION_ZSTD = 2; public const COMPRESSION_ZSTD_DEFAULT = 3; public const COMPRESSION_ZSTD_MIN = -131072; public const COMPRESSION_ZSTD_MAX = 22;" }; }
#[cfg(not(feature = "ext-redis-zstd"))]
macro_rules! zstd_constants {
    () => {
        ""
    };
}

#[cfg(feature = "ext-redis-igbinary")]
macro_rules! igbinary_constants {
    () => {
        "public const SERIALIZER_IGBINARY = 2;"
    };
}

#[cfg(not(feature = "ext-redis-igbinary"))]
macro_rules! igbinary_constants {
    () => {
        ""
    };
}

#[cfg(feature = "ext-redis-msgpack")]
macro_rules! msgpack_constants {
    () => {
        "public const SERIALIZER_MSGPACK = 3;"
    };
}

#[cfg(not(feature = "ext-redis-msgpack"))]
macro_rules! msgpack_constants {
    () => {
        ""
    };
}

macro_rules! redis_constants {
    () => {
        concat!(
            "public const REDIS_NOT_FOUND = 0;",
            "public const REDIS_STRING = 1;",
            "public const REDIS_SET = 2;",
            "public const REDIS_LIST = 3;",
            "public const REDIS_ZSET = 4;",
            "public const REDIS_HASH = 5;",
            "public const REDIS_STREAM = 6;",
            "public const REDIS_VECTORSET = 7;",
            "public const ATOMIC = 0;",
            "public const MULTI = 1;",
            "public const PIPELINE = 2;",
            "public const OPT_SERIALIZER = 1;",
            "public const OPT_PREFIX = 2;",
            "public const OPT_READ_TIMEOUT = 3;",
            "public const OPT_TCP_KEEPALIVE = 6;",
            "public const OPT_COMPRESSION = 7;",
            "public const OPT_REPLY_LITERAL = 8;",
            "public const OPT_COMPRESSION_LEVEL = 9;",
            "public const OPT_NULL_MULTIBULK_AS_NULL = 10;",
            "public const OPT_PACK_IGNORE_NUMBERS = 15;",
            "public const SERIALIZER_NONE = 0;",
            "public const SERIALIZER_PHP = 1;",
            igbinary_constants!(),
            msgpack_constants!(),
            "public const SERIALIZER_JSON = 4;",
            "public const COMPRESSION_NONE = 0;",
            lzf_constants!(),
            zstd_constants!(),
            lz4_constants!(),
            "public const OPT_SCAN = 4;",
            "public const SCAN_RETRY = 1;",
            "public const SCAN_NORETRY = 0;",
            "public const SCAN_PREFIX = 2;",
            "public const SCAN_NOPREFIX = 3;",
            "public const BEFORE = 'before';",
            "public const AFTER = 'after';",
            "public const LEFT = 'left';",
            "public const RIGHT = 'right';",
            "public const OPT_MAX_RETRIES = 11;",
            "public const OPT_BACKOFF_ALGORITHM = 12;",
            "public const BACKOFF_ALGORITHM_DEFAULT = 0;",
            "public const BACKOFF_ALGORITHM_CONSTANT = 6;",
            "public const BACKOFF_ALGORITHM_UNIFORM = 5;",
            "public const BACKOFF_ALGORITHM_EXPONENTIAL = 4;",
            "public const BACKOFF_ALGORITHM_FULL_JITTER = 2;",
            "public const BACKOFF_ALGORITHM_EQUAL_JITTER = 3;",
            "public const BACKOFF_ALGORITHM_DECORRELATED_JITTER = 1;",
            "public const OPT_BACKOFF_BASE = 13;",
            "public const OPT_BACKOFF_CAP = 14;",
        )
    };
}

redis_methods! {
    "__construct" = "public function __construct(?array $options = null)" => construct;
    "__destruct" = "public function __destruct()" => destruct;
    "_compress" = "public function _compress(string $value): string" => |vm, args| codec(vm, args, "_compress");
    "_uncompress" = "public function _uncompress(string $value): string" => |vm, args| codec(vm, args, "_uncompress");
    "_prefix" = "public function _prefix(string $key): string" => |vm, args| codec(vm, args, "_prefix");
    "_serialize" = "public function _serialize(mixed $value): string" => |vm, args| codec(vm, args, "_serialize");
    "_unserialize" = "public function _unserialize(string $value): mixed" => |vm, args| codec(vm, args, "_unserialize");
    "_pack" = "public function _pack(mixed $value): string" => |vm, args| codec(vm, args, "_pack");
    "_unpack" = "public function _unpack(string $value): mixed" => |vm, args| codec(vm, args, "_unpack");
    "blmpop" = "public function blmpop(float $timeout, array $keys, string $from, int $count = 1): Redis|array|null|false" => |vm, args| pop::call(vm, args, "BLMPOP");
    "blpop" = "public function blPop(string|array $key_or_keys, string|float|int $timeout_or_key, mixed ...$extra_args): Redis|array|null|false" => |vm, args| pop::call(vm, args, "BLPOP");
    "brpop" = "public function brPop(string|array $key_or_keys, string|float|int $timeout_or_key, mixed ...$extra_args): Redis|array|null|false" => |vm, args| pop::call(vm, args, "BRPOP");
    "brpoplpush" = "public function brpoplpush(string $src, string $dst, int|float $timeout): Redis|string|false" => |vm, args| pop::call(vm, args, "BRPOPLPUSH");
    "bzmpop" = "public function bzmpop(float $timeout, array $keys, string $from, int $count = 1): Redis|array|null|false" => |vm, args| pop::call(vm, args, "BZMPOP");
    "bzpopmax" = "public function bzPopMax(string|array $key, string|int $timeout_or_key, mixed ...$extra_args): Redis|array|false" => |vm, args| pop::call(vm, args, "BZPOPMAX");
    "bzpopmin" = "public function bzPopMin(string|array $key, string|int $timeout_or_key, mixed ...$extra_args): Redis|array|false" => |vm, args| pop::call(vm, args, "BZPOPMIN");
    "lmpop" = "public function lmpop(array $keys, string $from, int $count = 1): Redis|array|null|false" => |vm, args| pop::call(vm, args, "LMPOP");
    "lpos" = "public function lPos(string $key, mixed $value, ?array $options = null): Redis|null|bool|int|array" => |vm, args| pop::call(vm, args, "LPOS");
    "zmpop" = "public function zmpop(array $keys, string $from, int $count = 1): Redis|array|null|false" => |vm, args| pop::call(vm, args, "ZMPOP");
    "bitop" = "public function bitop(string $operation, string $deskey, string $srckey, string ...$other_keys): Redis|int|false" => |vm, args| commands::dispatch(vm, args, "BITOP");
    "bitpos" = "public function bitpos(string $key, bool $bit, int $start = 0, int $end = -1, bool $bybit = false): Redis|int|false" => |vm, args| commands::dispatch(vm, args, "BITPOS");
    "copy" = "public function copy(string $src, string $dst, ?array $options = null): Redis|bool" => |vm, args| commands::dispatch(vm, args, "COPY");
    "lcs" = "public function lcs(string $key1, string $key2, ?array $options = null): Redis|string|array|int|false" => |vm, args| commands::dispatch(vm, args, "LCS");
    "object" = "public function object(string $subcommand, string $key): Redis|int|string|false" => |vm, args| commands::dispatch(vm, args, "OBJECT");
    "restore" = "public function restore(string $key, int $ttl, string $value, ?array $options = null): Redis|bool" => |vm, args| commands::dispatch(vm, args, "RESTORE");
    "sintercard" = "public function sintercard(array $keys, int $limit = -1): Redis|int|false" => |vm, args| commands::dispatch(vm, args, "SINTERCARD");
    "zintercard" = "public function zintercard(array $keys, int $limit = -1): Redis|int|false" => |vm, args| commands::dispatch(vm, args, "ZINTERCARD");
    "role" = "public function role(): mixed" => |vm, args| commands::simple(vm, args, "ROLE", "", Reply::Raw);
    "delifeq" = "public function delifeq(string $key, mixed $value): Redis|int|false" => |vm, args| commands::simple(vm, args, "DELIFEQ", "kv", Reply::Count);
    "acl" = "public function acl(string $subcmd, string ...$args): mixed" => admin::standalone_acl;
    "debug" = "public function debug(string $key): Redis|string" => |vm, args| commands::simple(vm, args, "DEBUG", "k", Reply::Bulk);
    "expiremember" = "public function expiremember(string $key, string $field, int $ttl, ?string $unit = null): Redis|int|false" => |vm, args| commands::simple(vm, args, "EXPIREMEMBER", "ksss", Reply::Count);
    "expirememberat" = "public function expirememberat(string $key, string $field, int $timestamp): Redis|int|false" => |vm, args| commands::simple(vm, args, "EXPIREMEMBERAT", "kss", Reply::Count);
    "failover" = "public function failover(?array $to = null, bool $abort = false, int $timeout = 0): Redis|bool" => admin::failover;
    "function" = "public function function(string $operation, mixed ...$args): Redis|bool|string|array" => admin::function;
    "migrate" = "public function migrate(string $host, int $port, string|array $key, int $dstdb, int $timeout, bool $copy = false, bool $replace = false, #[\\SensitiveParameter] mixed $credentials = null): Redis|bool" => admin::migrate;
    "pubsub" = "public function pubsub(string $command, mixed $arg = null): mixed" => admin::pubsub;
    "reset" = "public function reset(): Redis|bool" => admin::reset;
    "replicaof" = "public function replicaof(?string $host = null, int $port = 6379): Redis|bool" => |vm, args| admin::replicaof(vm, args, "REPLICAOF");
    "slaveof" = "public function slaveof(?string $host = null, int $port = 6379): Redis|bool" => |vm, args| admin::replicaof(vm, args, "SLAVEOF");
    "servername" = "public function serverName(): string|false" => |vm, _| admin::server(vm, b"server");
    "serverversion" = "public function serverVersion(): string|false" => |vm, _| admin::server(vm, b"version");
    "slowlog" = "public function slowlog(string $operation, int $length = 0): mixed" => admin::slowlog;
    "getwithmeta" = "public function getWithMeta(string $key): Redis|array|false" => |vm, args| commands::simple(vm, args, "GET", "k", Reply::DataWithMetadata);
    "hgetwithmeta" = "public function hGetWithMeta(string $key, string $member): mixed" => |vm, args| commands::simple(vm, args, "HGET", "ks", Reply::DataWithMetadata);
    "hrandfield" = "public function hRandField(string $key, ?array $options = null): Redis|string|array|false" => |vm, args| commands::dispatch(vm, args, "HRANDFIELD");
    "sort" = "public function sort(string $key, ?array $options = null): mixed" => |vm, args| sort::call(vm, args, "SORT");
    "sort_ro" = "public function sort_ro(string $key, ?array $options = null): mixed" => |vm, args| sort::call(vm, args, "SORT_RO");
    "sortasc" = "public function sortAsc(string $key, ?string $pattern = null, mixed $get = null, int $offset = -1, int $count = -1, ?string $store = null): array" => |vm, args| sort::call(vm, args, "ASC");
    "sortascalpha" = "public function sortAscAlpha(string $key, ?string $pattern = null, mixed $get = null, int $offset = -1, int $count = -1, ?string $store = null): array" => |vm, args| sort::call(vm, args, "ASCALPHA");
    "sortdesc" = "public function sortDesc(string $key, ?string $pattern = null, mixed $get = null, int $offset = -1, int $count = -1, ?string $store = null): array" => |vm, args| sort::call(vm, args, "DESC");
    "sortdescalpha" = "public function sortDescAlpha(string $key, ?string $pattern = null, mixed $get = null, int $offset = -1, int $count = -1, ?string $store = null): array" => |vm, args| sort::call(vm, args, "DESCALPHA");
    "vadd" = "public function vadd(string $key, array $values, mixed $element, array|null $options = null): Redis|int|false" => |vm, args| vector::call(vm, args, "VADD");
    "vcard" = "public function vcard(string $key): Redis|int|false" => |vm, args| commands::simple(vm, args, "VCARD", "k", Reply::Count);
    "vdim" = "public function vdim(string $key): Redis|int|false" => |vm, args| commands::simple(vm, args, "VDIM", "k", Reply::Count);
    "vemb" = "public function vemb(string $key, mixed $member, bool $raw = false): Redis|array|false" => |vm, args| vector::call(vm, args, "VEMB");
    "vgetattr" = "public function vgetattr(string $key, mixed $member, bool $decode = true): Redis|array|string|false" => |vm, args| vector::call(vm, args, "VGETATTR");
    "vinfo" = "public function vinfo(string $key): Redis|array|false" => |vm, args| vector::call(vm, args, "VINFO");
    "vismember" = "public function vismember(string $key, mixed $member): Redis|bool" => |vm, args| commands::simple(vm, args, "VISMEMBER", "kv", Reply::Bool);
    "vlinks" = "public function vlinks(string $key, mixed $member, bool $withscores = false): Redis|array|false" => |vm, args| vector::call(vm, args, "VLINKS");
    "vrandmember" = "public function vrandmember(string $key, int $count = 0): Redis|array|string|false" => |vm, args| vector::call(vm, args, "VRANDMEMBER");
    "vrange" = "public function vrange(string $key, string $min, string $max, int $count = -1): Redis|array|false" => |vm, args| vector::call(vm, args, "VRANGE");
    "vrem" = "public function vrem(string $key, mixed $member): Redis|int|false" => |vm, args| commands::simple(vm, args, "VREM", "kv", Reply::Count);
    "vsetattr" = "public function vsetattr(string $key, mixed $member, array|string $attributes): Redis|int|false" => |vm, args| vector::call(vm, args, "VSETATTR");
    "vsim" = "public function vsim(string $key, mixed $member, array|null $options = null): Redis|array|false" => |vm, args| vector::call(vm, args, "VSIM");
    "zrandmember" = "public function zRandMember(string $key, ?array $options = null): Redis|string|array" => |vm, args| commands::dispatch(vm, args, "ZRANDMEMBER");
    "zrangestore" = "public function zrangestore(string $dstkey, string $srckey, string $start, string $end, array|bool|null $options = null): Redis|int|false" => |vm, args| commands::dispatch(vm, args, "ZRANGESTORE");
    "append" = "public function append(string $key, mixed $value): Redis|int|false" => |vm, args| commands::simple(vm, args, "APPEND", "ks", Reply::Count);
    "auth" = "public function auth(mixed $credentials): Redis|bool" => commands::auth;
    "bgsave" = "public function bgSave(): Redis|bool" => |vm, args| commands::simple(vm, args, "BGSAVE", "", Reply::Status);
    "bgrewriteaof" = "public function bgrewriteaof(): Redis|bool" => |vm, args| commands::simple(vm, args, "BGREWRITEAOF", "", Reply::Status);
    "waitaof" = "public function waitaof(int $numlocal, int $numreplicas, int $timeout): Redis|array|false" => |vm, args| commands::simple(vm, args, "WAITAOF", "sss", Reply::Strings);
    "clearlasterror" = "public function clearLastError(): bool" => |vm, _| property(vm, "clearLastError");
    "close" = "public function close(): bool" => disconnected;
    "connect" = "public function connect(string $host, int $port = 6379, float $timeout = 0, ?string $persistent_id = null, int $retry_interval = 0, float $read_timeout = 0, ?array $context = null): bool" => |vm, args| connect(vm, args, false);
    "dbsize" = "public function dbSize(): Redis|int|false" => |vm, args| commands::simple(vm, args, "DBSIZE", "", Reply::Count);
    "decr" = "public function decr(string $key, int $by = 1): Redis|int|false" => |vm, args| commands::simple(vm, args, "DECRBY", "ks", Reply::Count);
    "decrby" = "public function decrBy(string $key, int $value): Redis|int|false" => |vm, args| commands::simple(vm, args, "DECRBY", "ks", Reply::Count);
    "del" = "public function del(array|string $key, string ...$other_keys): Redis|int|false" => |vm, args| commands::simple(vm, args, "DEL", "K", Reply::Count);
    "delete" = "public function delete(array|string $key, string ...$other_keys): Redis|int|false" => |vm, args| commands::simple(vm, args, "DEL", "K", Reply::Count);
    "discard" = "public function discard(): Redis|bool" => discard;
    "dump" = "public function dump(string $key): Redis|string|false" => |vm, args| commands::simple(vm, args, "DUMP", "k", Reply::Raw);
    "echo" = "public function echo(string $str): Redis|string|false" => |vm, args| commands::simple(vm, args, "ECHO", "s", Reply::Raw);
    "eval" = "public function eval(string $script, array $args = [], int $num_keys = 0): mixed" => |vm, args| commands::dispatch(vm, args, "EVAL");
    "eval_ro" = "public function eval_ro(string $script_sha, array $args = [], int $num_keys = 0): mixed" => |vm, args| commands::dispatch(vm, args, "EVAL_RO");
    "evalsha" = "public function evalsha(string $sha1, array $args = [], int $num_keys = 0): mixed" => |vm, args| commands::dispatch(vm, args, "EVALSHA");
    "evalsha_ro" = "public function evalsha_ro(string $sha1, array $args = [], int $num_keys = 0): mixed" => |vm, args| commands::dispatch(vm, args, "EVALSHA_RO");
    "exec" = "public function exec(): Redis|array|false" => exec;
    "exists" = "public function exists(mixed $key, mixed ...$other_keys): Redis|int|bool" => |vm, args| commands::simple(vm, args, "EXISTS", "K", Reply::Count);
    "expire" = "public function expire(string $key, int $timeout, ?string $mode = null): Redis|bool" => |vm, args| commands::simple(vm, args, "EXPIRE", "kss", Reply::Bool);
    "expireat" = "public function expireAt(string $key, int $timestamp, ?string $mode = null): Redis|bool" => |vm, args| commands::simple(vm, args, "EXPIREAT", "kss", Reply::Bool);
    "expiretime" = "public function expiretime(string $key): Redis|int|false" => |vm, args| commands::simple(vm, args, "EXPIRETIME", "k", Reply::Count);
    "pexpiretime" = "public function pexpiretime(string $key): Redis|int|false" => |vm, args| commands::simple(vm, args, "PEXPIRETIME", "k", Reply::Count);
    "fcall" = "public function fcall(string $fn, array $keys = [], array $args = []): mixed" => |vm, args| commands::dispatch(vm, args, "FCALL");
    "fcall_ro" = "public function fcall_ro(string $fn, array $keys = [], array $args = []): mixed" => |vm, args| commands::dispatch(vm, args, "FCALL_RO");
    "flushall" = "public function flushAll(?bool $sync = null): Redis|bool" => |vm, args| commands::dispatch(vm, args, "FLUSHALL");
    "flushdb" = "public function flushDB(?bool $sync = null): Redis|bool" => |vm, args| commands::dispatch(vm, args, "FLUSHDB");
    "get" = "public function get(string $key): mixed" => |vm, args| commands::simple(vm, args, "GET", "k", Reply::Data);
    "getauth" = "public function getAuth(): mixed" => |vm, _| property(vm, "getAuth");
    "getbit" = "public function getBit(string $key, int $idx): Redis|int|false" => |vm, args| commands::simple(vm, args, "GETBIT", "ks", Reply::Count);
    "getdbnum" = "public function getDBNum(): int" => |vm, _| property(vm, "getDBNum");
    "getdel" = "public function getDel(string $key): Redis|string|bool" => |vm, args| commands::simple(vm, args, "GETDEL", "k", Reply::Data);
    "gethost" = "public function getHost(): string" => |vm, _| property(vm, "getHost");
    "getlasterror" = "public function getLastError(): ?string" => |vm, _| property(vm, "getLastError");
    "getmode" = "public function getMode(): int" => |vm, _| property(vm, "getMode");
    "getoption" = "public function getOption(int $option): mixed" => get_option;
    "getpersistentid" = "public function getPersistentID(): ?string" => |vm, _| property(vm, "getPersistentID");
    "getport" = "public function getPort(): int" => |vm, _| property(vm, "getPort");
    "getrange" = "public function getRange(string $key, int $start, int $end): Redis|string|false" => |vm, args| commands::simple(vm, args, "GETRANGE", "kss", Reply::Raw);
    "getreadtimeout" = "public function getReadTimeout(): float" => |vm, _| property(vm, "getReadTimeout");
    "getset" = "public function getset(string $key, mixed $value): Redis|string|false" => |vm, args| commands::simple(vm, args, "GETSET", "kv", Reply::Data);
    "gettimeout" = "public function getTimeout(): float|false" => |vm, _| property(vm, "getTimeout");
    "gettransferredbytes" = "public function getTransferredBytes(): array" => |vm, _| property(vm, "getTransferredBytes");
    "cleartransferredbytes" = "public function clearTransferredBytes(): void" => |vm, _| property(vm, "clearTransferredBytes");
    "geoadd" = "public function geoadd(string $key, float $lng, float $lat, string $member, mixed ...$other_triples_and_options): Redis|int|false" => |vm, args| geo::call(vm, args, "GEOADD");
    "geodist" = "public function geodist(string $key, string $src, string $dst, ?string $unit = null): Redis|float|false" => |vm, args| commands::simple(vm, args, "GEODIST", "ksss", Reply::Float);
    "geohash" = "public function geohash(string $key, string $member, string ...$other_members): Redis|array|false" => |vm, args| commands::simple(vm, args, "GEOHASH", "kV", Reply::Strings);
    "geopos" = "public function geopos(string $key, string $member, string ...$other_members): Redis|array|false" => |vm, args| commands::simple(vm, args, "GEOPOS", "kV", Reply::GeoPositions);
    "georadius" = "public function georadius(string $key, float $lng, float $lat, float $radius, string $unit, array $options = []): mixed" => |vm, args| geo::call(vm, args, "GEORADIUS");
    "georadius_ro" = "public function georadius_ro(string $key, float $lng, float $lat, float $radius, string $unit, array $options = []): mixed" => |vm, args| geo::call(vm, args, "GEORADIUS_RO");
    "georadiusbymember" = "public function georadiusbymember(string $key, string $member, float $radius, string $unit, array $options = []): mixed" => |vm, args| geo::call(vm, args, "GEORADIUSBYMEMBER");
    "georadiusbymember_ro" = "public function georadiusbymember_ro(string $key, string $member, float $radius, string $unit, array $options = []): mixed" => |vm, args| geo::call(vm, args, "GEORADIUSBYMEMBER_RO");
    "geosearch" = "public function geosearch(string $key, array|string $position, array|int|float $shape, string $unit, array $options = []): array" => |vm, args| geo::call(vm, args, "GEOSEARCH");
    "geosearchstore" = "public function geosearchstore(string $dst, string $src, array|string $position, array|int|float $shape, string $unit, array $options = []): Redis|array|int|false" => |vm, args| geo::call(vm, args, "GEOSEARCHSTORE");
    "hexpire" = "public function hexpire(string $key, int $ttl, array $fields, ?string $mode = NULL): Redis|array|false" => |vm, args| hash_fields::call(vm, args, "HEXPIRE");
    "hexpireat" = "public function hexpireat(string $key, int $time, array $fields, ?string $mode = NULL): Redis|array|false" => |vm, args| hash_fields::call(vm, args, "HEXPIREAT");
    "hexpiretime" = "public function hexpiretime(string $key, array $fields): Redis|array|false" => |vm, args| hash_fields::call(vm, args, "HEXPIRETIME");
    "hgetdel" = "public function hgetdel(string $key, array $fields): Redis|array|false" => |vm, args| hash_fields::call(vm, args, "HGETDEL");
    "hgetex" = "public function hgetex(string $key, array $fields, string|array|null $expiry = null): Redis|array|false" => |vm, args| hash_fields::call(vm, args, "HGETEX");
    "hpersist" = "public function hpersist(string $key, array $fields): Redis|array|false" => |vm, args| hash_fields::call(vm, args, "HPERSIST");
    "hpexpire" = "public function hpexpire(string $key, int $ttl, array $fields, ?string $mode = NULL): Redis|array|false" => |vm, args| hash_fields::call(vm, args, "HPEXPIRE");
    "hpexpireat" = "public function hpexpireat(string $key, int $mstime, array $fields, ?string $mode = NULL): Redis|array|false" => |vm, args| hash_fields::call(vm, args, "HPEXPIREAT");
    "hpexpiretime" = "public function hpexpiretime(string $key, array $fields): Redis|array|false" => |vm, args| hash_fields::call(vm, args, "HPEXPIRETIME");
    "hpttl" = "public function hpttl(string $key, array $fields): Redis|array|false" => |vm, args| hash_fields::call(vm, args, "HPTTL");
    "hsetex" = "public function hsetex(string $key, array $fields, ?array $expiry = null): Redis|int|false" => |vm, args| hash_fields::call(vm, args, "HSETEX");
    "httl" = "public function httl(string $key, array $fields): Redis|array|false" => |vm, args| hash_fields::call(vm, args, "HTTL");
    "hdel" = "public function hDel(string $key, string $field, string ...$other_fields): Redis|int|false" => |vm, args| commands::simple(vm, args, "HDEL", "kS", Reply::Count);
    "hexists" = "public function hExists(string $key, string $field): Redis|bool" => |vm, args| commands::simple(vm, args, "HEXISTS", "ks", Reply::Bool);
    "hget" = "public function hGet(string $key, string $member): mixed" => |vm, args| commands::simple(vm, args, "HGET", "ks", Reply::Data);
    "hgetall" = "public function hGetAll(string $key): Redis|array|false" => |vm, args| commands::simple(vm, args, "HGETALL", "k", Reply::Hash);
    "hincrby" = "public function hIncrBy(string $key, string $field, int $value): Redis|int|false" => |vm, args| commands::simple(vm, args, "HINCRBY", "kss", Reply::Count);
    "hincrbyfloat" = "public function hIncrByFloat(string $key, string $field, float $value): Redis|float|false" => |vm, args| commands::simple(vm, args, "HINCRBYFLOAT", "kss", Reply::Float);
    "hkeys" = "public function hKeys(string $key): Redis|array|false" => |vm, args| commands::simple(vm, args, "HKEYS", "k", Reply::Strings);
    "hlen" = "public function hLen(string $key): Redis|int|false" => |vm, args| commands::simple(vm, args, "HLEN", "k", Reply::Count);
    "hmset" = "public function hMset(string $key, array $fieldvals): Redis|bool" => |vm, args| commands::dispatch(vm, args, "HMSET");
    "hset" = "public function hSet(string $key, mixed ...$fields_and_vals): Redis|int|false" => |vm, args| commands::dispatch(vm, args, "HSET");
    "hsetnx" = "public function hSetNx(string $key, string $field, mixed $value): Redis|bool" => |vm, args| commands::simple(vm, args, "HSETNX", "ksv", Reply::Bool);
    "hstrlen" = "public function hStrLen(string $key, string $field): Redis|int|false" => |vm, args| commands::simple(vm, args, "HSTRLEN", "ks", Reply::Count);
    "hvals" = "public function hVals(string $key): Redis|array|false" => |vm, args| commands::simple(vm, args, "HVALS", "k", Reply::DataList);
    "hscan" = "public function hscan(string $key, string|int|null &$iterator, ?string $pattern = null, int $count = 0): Redis|array|bool" => |vm, args| commands::scan(vm, args, "HSCAN");
    "incr" = "public function incr(string $key, int $by = 1): Redis|int|false" => |vm, args| commands::simple(vm, args, "INCRBY", "ks", Reply::Count);
    "incrby" = "public function incrBy(string $key, int $value): Redis|int|false" => |vm, args| commands::simple(vm, args, "INCRBY", "ks", Reply::Count);
    "incrbyfloat" = "public function incrByFloat(string $key, float $value): Redis|float|false" => |vm, args| commands::simple(vm, args, "INCRBYFLOAT", "ks", Reply::Float);
    "isconnected" = "public function isConnected(): bool" => |vm, _| property(vm, "isConnected");
    "keys" = "public function keys(string $pattern)" => |vm, args| commands::simple(vm, args, "KEYS", "k", Reply::Strings);
    "llen" = "public function lLen(string $key): Redis|int|false" => |vm, args| commands::simple(vm, args, "LLEN", "k", Reply::Count);
    "lpop" = "public function lPop(string $key, int $count = 0): Redis|array|string|bool" => |vm, args| commands::simple(vm, args, "LPOP", "ks", Reply::Data);
    "lpush" = "public function lPush(string $key, mixed ...$elements): Redis|int|false" => |vm, args| commands::simple(vm, args, "LPUSH", "kV", Reply::Count);
    "rpush" = "public function rPush(string $key, mixed ...$elements): Redis|int|false" => |vm, args| commands::simple(vm, args, "RPUSH", "kV", Reply::Count);
    "lpushx" = "public function lPushx(string $key, mixed $value): Redis|int|false" => |vm, args| commands::simple(vm, args, "LPUSHX", "kv", Reply::Count);
    "rpushx" = "public function rPushx(string $key, mixed $value): Redis|int|false" => |vm, args| commands::simple(vm, args, "RPUSHX", "kv", Reply::Count);
    "lset" = "public function lSet(string $key, int $index, mixed $value): Redis|bool" => |vm, args| commands::simple(vm, args, "LSET", "ksv", Reply::Status);
    "lastsave" = "public function lastSave(): int" => |vm, args| commands::simple(vm, args, "LASTSAVE", "", Reply::Count);
    "lindex" = "public function lindex(string $key, int $index): mixed" => |vm, args| commands::simple(vm, args, "LINDEX", "ks", Reply::Data);
    "lrange" = "public function lrange(string $key, int $start, int $end): Redis|array|false" => |vm, args| commands::simple(vm, args, "LRANGE", "kss", Reply::DataList);
    "ltrim" = "public function ltrim(string $key, int $start, int $end): Redis|bool" => |vm, args| commands::simple(vm, args, "LTRIM", "kss", Reply::Status);
    "mget" = "public function mget(array $keys): Redis|array|false" => |vm, args| commands::simple(vm, args, "MGET", "K", Reply::DataList);
    "move" = "public function move(string $key, int $index): Redis|bool" => |vm, args| commands::simple(vm, args, "MOVE", "ks", Reply::Bool);
    "mset" = "public function mset(array $key_values): Redis|bool" => |vm, args| commands::dispatch(vm, args, "MSET");
    "msetnx" = "public function msetnx(array $key_values): Redis|bool" => |vm, args| commands::dispatch(vm, args, "MSETNX");
    "multi" = "public function multi(int $value = Redis::MULTI): Redis|bool" => |vm, args| begin(vm, if has_arg(args, 0) { to_long(&arg(args, 0)) } else { MULTI });
    "open" = "public function open(string $host, int $port = 6379, float $timeout = 0, ?string $persistent_id = null, int $retry_interval = 0, float $read_timeout = 0, ?array $context = null): bool" => |vm, args| connect(vm, args, false);
    "pconnect" = "public function pconnect(string $host, int $port = 6379, float $timeout = 0, ?string $persistent_id = null, int $retry_interval = 0, float $read_timeout = 0, ?array $context = null): bool" => |vm, args| connect(vm, args, true);
    "persist" = "public function persist(string $key): Redis|bool" => |vm, args| commands::simple(vm, args, "PERSIST", "k", Reply::Bool);
    "pexpire" = "public function pexpire(string $key, int $timeout, ?string $mode = null): bool" => |vm, args| commands::simple(vm, args, "PEXPIRE", "kss", Reply::Bool);
    "pexpireat" = "public function pexpireAt(string $key, int $timestamp, ?string $mode = null): Redis|bool" => |vm, args| commands::simple(vm, args, "PEXPIREAT", "kss", Reply::Bool);
    "pfadd" = "public function pfadd(string $key, array $elements): Redis|int" => |vm, args| commands::simple(vm, args, "PFADD", "kV", Reply::Bool);
    "pfcount" = "public function pfcount(array|string $key_or_keys): Redis|int|false" => |vm, args| commands::simple(vm, args, "PFCOUNT", "K", Reply::Count);
    "pfmerge" = "public function pfmerge(string $dst, array $srckeys): Redis|bool" => |vm, args| commands::simple(vm, args, "PFMERGE", "kK", Reply::Status);
    "ping" = "public function ping(?string $message = null): Redis|string|bool" => |vm, args| commands::dispatch(vm, args, "PING");
    "pipeline" = "public function pipeline(): Redis|bool" => |vm, _| begin(vm, PIPELINE);
    "popen" = "public function popen(string $host, int $port = 6379, float $timeout = 0, ?string $persistent_id = null, int $retry_interval = 0, float $read_timeout = 0, ?array $context = null): bool" => |vm, args| connect(vm, args, true);
    "psetex" = "public function psetex(string $key, int $expire, mixed $value): Redis|bool" => |vm, args| commands::simple(vm, args, "PSETEX", "ksv", Reply::Status);
    "pttl" = "public function pttl(string $key): Redis|int|false" => |vm, args| commands::simple(vm, args, "PTTL", "k", Reply::Count);
    "publish" = "public function publish(string $channel, string $message): Redis|int|false" => |vm, args| commands::simple(vm, args, "PUBLISH", "ks", Reply::Count);
    "rpop" = "public function rPop(string $key, int $count = 0): Redis|array|string|bool" => |vm, args| commands::simple(vm, args, "RPOP", "ks", Reply::Data);
    "randomkey" = "public function randomKey(): Redis|string|false" => |vm, args| commands::simple(vm, args, "RANDOMKEY", "", Reply::Data);
    "rawcommand" = "public function rawcommand(string $command, mixed ...$args): mixed" => |vm, args| commands::dispatch(vm, args, "RAWCOMMAND");
    "rename" = "public function rename(string $old_name, string $new_name): Redis|bool" => |vm, args| commands::simple(vm, args, "RENAME", "kk", Reply::Status);
    "renamenx" = "public function renameNx(string $key_src, string $key_dst): Redis|bool" => |vm, args| commands::simple(vm, args, "RENAMENX", "kk", Reply::Bool);
    "rpoplpush" = "public function rpoplpush(string $srckey, string $dstkey): Redis|string|false" => |vm, args| commands::simple(vm, args, "RPOPLPUSH", "kk", Reply::Data);
    "sadd" = "public function sAdd(string $key, mixed $value, mixed ...$other_values): Redis|int|false" => |vm, args| commands::simple(vm, args, "SADD", "kV", Reply::Count);
    "sdiff" = "public function sDiff(string $key, string ...$other_keys): Redis|array|false" => |vm, args| commands::simple(vm, args, "SDIFF", "K", Reply::DataList);
    "sdiffstore" = "public function sDiffStore(string $dst, string $key, string ...$other_keys): Redis|int|false" => |vm, args| commands::simple(vm, args, "SDIFFSTORE", "kK", Reply::Count);
    "sinter" = "public function sInter(array|string $key, string ...$other_keys): Redis|array|false" => |vm, args| commands::simple(vm, args, "SINTER", "K", Reply::DataList);
    "sinterstore" = "public function sInterStore(array|string $key, string ...$other_keys): Redis|int|false" => |vm, args| commands::simple(vm, args, "SINTERSTORE", "K", Reply::Count);
    "smembers" = "public function sMembers(string $key): Redis|array|false" => |vm, args| commands::simple(vm, args, "SMEMBERS", "k", Reply::DataList);
    "smove" = "public function sMove(string $src, string $dst, mixed $value): Redis|bool" => |vm, args| commands::simple(vm, args, "SMOVE", "kkv", Reply::Bool);
    "sunion" = "public function sUnion(string $key, string ...$other_keys): Redis|array|false" => |vm, args| commands::simple(vm, args, "SUNION", "K", Reply::DataList);
    "sunionstore" = "public function sUnionStore(string $dst, string $key, string ...$other_keys): Redis|int|false" => |vm, args| commands::simple(vm, args, "SUNIONSTORE", "kK", Reply::Count);
    "save" = "public function save(): Redis|bool" => |vm, args| commands::simple(vm, args, "SAVE", "", Reply::Status);
    "scan" = "public function scan(string|int|null &$iterator, ?string $pattern = null, int $count = 0, ?string $type = null): array|false" => |vm, args| commands::scan(vm, args, "SCAN");
    "scard" = "public function scard(string $key): Redis|int|false" => |vm, args| commands::simple(vm, args, "SCARD", "k", Reply::Count);
    "select" = "public function select(int $db): Redis|bool" => |vm, args| commands::dispatch(vm, args, "SELECT");
    "set" = "public function set(string $key, mixed $value, mixed $options = null): Redis|string|bool" => |vm, args| commands::dispatch(vm, args, "SET");
    "setbit" = "public function setBit(string $key, int $idx, bool $value): Redis|int|false" => |vm, args| commands::simple(vm, args, "SETBIT", "ksb", Reply::Count);
    "setrange" = "public function setRange(string $key, int $index, string $value): Redis|int|false" => |vm, args| commands::simple(vm, args, "SETRANGE", "kss", Reply::Count);
    "setoption" = "public function setOption(int $option, mixed $value): bool" => set_option;
    "setex" = "public function setex(string $key, int $expire, mixed $value)" => |vm, args| commands::simple(vm, args, "SETEX", "ksv", Reply::Status);
    "setnx" = "public function setnx(string $key, mixed $value): Redis|bool" => |vm, args| commands::simple(vm, args, "SETNX", "kv", Reply::Bool);
    "sismember" = "public function sismember(string $key, mixed $value): Redis|bool" => |vm, args| commands::simple(vm, args, "SISMEMBER", "kv", Reply::Bool);
    "touch" = "public function touch(array|string $key_or_array, string ...$more_keys): Redis|int|false" => |vm, args| commands::simple(vm, args, "TOUCH", "K", Reply::Count);
    "srem" = "public function srem(string $key, mixed $value, mixed ...$other_values): Redis|int|false" => |vm, args| commands::simple(vm, args, "SREM", "kV", Reply::Count);
    "sscan" = "public function sscan(string $key, string|int|null &$iterator, ?string $pattern = null, int $count = 0): array|false" => |vm, args| commands::scan(vm, args, "SSCAN");
    "strlen" = "public function strlen(string $key): Redis|int|false" => |vm, args| commands::simple(vm, args, "STRLEN", "k", Reply::Count);
    "swapdb" = "public function swapdb(int $src, int $dst): Redis|bool" => |vm, args| commands::simple(vm, args, "SWAPDB", "ss", Reply::Status);
    "time" = "public function time(): Redis|array" => |vm, args| commands::simple(vm, args, "TIME", "", Reply::Strings);
    "ttl" = "public function ttl(string $key): Redis|int|false" => |vm, args| commands::simple(vm, args, "TTL", "k", Reply::Count);
    "type" = "public function type(string $key): Redis|int|false" => |vm, args| commands::simple(vm, args, "TYPE", "k", Reply::Type);
    "unlink" = "public function unlink(array|string $key, string ...$other_keys): Redis|int|false" => |vm, args| commands::simple(vm, args, "UNLINK", "K", Reply::Count);
    "unwatch" = "public function unwatch(): Redis|bool" => |vm, args| commands::simple(vm, args, "UNWATCH", "", Reply::Watch(false));
    "watch" = "public function watch(array|string $key, string ...$other_keys): Redis|bool" => |vm, args| commands::simple(vm, args, "WATCH", "K", Reply::Watch(true));
    "wait" = "public function wait(int $numreplicas, int $timeout): int|false" => |vm, args| commands::simple(vm, args, "WAIT", "ss", Reply::Count);
    "xack" = "public function xack(string $key, string $group, array $ids): int|false" => |vm, args| streams::call(vm, args, "XACK");
    "xadd" = "public function xadd(string $key, string $id, array $values, int $maxlen = 0, bool $approx = false, bool $nomkstream = false): Redis|string|false" => |vm, args| streams::call(vm, args, "XADD");
    "xautoclaim" = "public function xautoclaim(string $key, string $group, string $consumer, int $min_idle, string $start, int $count = -1, bool $justid = false): Redis|bool|array" => |vm, args| streams::call(vm, args, "XAUTOCLAIM");
    "xclaim" = "public function xclaim(string $key, string $group, string $consumer, int $min_idle, array $ids, array $options): Redis|array|bool" => |vm, args| streams::call(vm, args, "XCLAIM");
    "xgroup" = "public function xgroup(string $operation, ?string $key = null, ?string $group = null, ?string $id_or_consumer = null, bool $mkstream = false, int $entries_read = -2): mixed" => |vm, args| streams::call(vm, args, "XGROUP");
    "xinfo" = "public function xinfo(string $operation, ?string $arg1 = null, ?string $arg2 = null, int $count = -1): mixed" => |vm, args| streams::call(vm, args, "XINFO");
    "xpending" = "public function xpending(string $key, string $group, ?string $start = null, ?string $end = null, int $count = -1, ?string $consumer = null): Redis|array|false" => |vm, args| streams::call(vm, args, "XPENDING");
    "xrange" = "public function xrange(string $key, string $start, string $end, int $count = -1): Redis|array|bool" => |vm, args| streams::call(vm, args, "XRANGE");
    "xread" = "public function xread(array $streams, int $count = -1, int $block = -1): Redis|array|bool" => |vm, args| streams::call(vm, args, "XREAD");
    "xreadgroup" = "public function xreadgroup(string $group, string $consumer, array $streams, int $count = 1, int $block = 1): Redis|array|bool" => |vm, args| streams::call(vm, args, "XREADGROUP");
    "xrevrange" = "public function xrevrange(string $key, string $end, string $start, int $count = -1): Redis|array|bool" => |vm, args| streams::call(vm, args, "XREVRANGE");
    "xtrim" = "public function xtrim(string $key, string $threshold, bool $approx = false, bool $minid = false, int $limit = -1): Redis|int|false" => |vm, args| streams::call(vm, args, "XTRIM");
    "xdel" = "public function xdel(string $key, array $ids): Redis|int|false" => |vm, args| commands::simple(vm, args, "XDEL", "kS", Reply::Count);
    "xlen" = "public function xlen(string $key): Redis|int|false" => |vm, args| commands::simple(vm, args, "XLEN", "k", Reply::Count);
    "zadd" = "public function zAdd(string $key, array|float $score_or_options, mixed ...$more_scores_and_mems): Redis|int|float|false" => |vm, args| commands::dispatch(vm, args, "ZADD");
    "zcard" = "public function zCard(string $key): Redis|int|false" => |vm, args| commands::simple(vm, args, "ZCARD", "k", Reply::Count);
    "zcount" = "public function zCount(string $key, string|int $start, string|int $end): Redis|int|false" => |vm, args| commands::simple(vm, args, "ZCOUNT", "kss", Reply::Count);
    "zincrby" = "public function zIncrBy(string $key, float $value, mixed $member): Redis|float|false" => |vm, args| commands::simple(vm, args, "ZINCRBY", "ksv", Reply::Float);
    "zlexcount" = "public function zLexCount(string $key, string $min, string $max): Redis|int|false" => |vm, args| commands::simple(vm, args, "ZLEXCOUNT", "kss", Reply::Count);
    "zmscore" = "public function zMscore(string $key, mixed $member, mixed ...$other_members): Redis|array|false" => |vm, args| commands::simple(vm, args, "ZMSCORE", "kV", Reply::Floats);
    "zrange" = "public function zRange(string $key, string|int $start, string|int $end, array|bool|null $options = null): Redis|array|false" => |vm, args| commands::dispatch(vm, args, "ZRANGE");
    "zrank" = "public function zRank(string $key, mixed $member): Redis|int|false" => |vm, args| commands::simple(vm, args, "ZRANK", "kv", Reply::Count);
    "zrem" = "public function zRem(mixed $key, mixed $member, mixed ...$other_members): Redis|int|false" => |vm, args| commands::simple(vm, args, "ZREM", "kV", Reply::Count);
    "zremrangebylex" = "public function zRemRangeByLex(string $key, string $min, string $max): Redis|int|false" => |vm, args| commands::simple(vm, args, "ZREMRANGEBYLEX", "kss", Reply::Count);
    "zremrangebyrank" = "public function zRemRangeByRank(string $key, int $start, int $end): Redis|int|false" => |vm, args| commands::simple(vm, args, "ZREMRANGEBYRANK", "kss", Reply::Count);
    "zremrangebyscore" = "public function zRemRangeByScore(string $key, string $start, string $end): Redis|int|false" => |vm, args| commands::simple(vm, args, "ZREMRANGEBYSCORE", "kss", Reply::Count);
    "zrevrange" = "public function zRevRange(string $key, int $start, int $end, mixed $scores = null): Redis|array|false" => |vm, args| commands::dispatch(vm, args, "ZREVRANGE");
    "zrevrank" = "public function zRevRank(string $key, mixed $member): Redis|int|false" => |vm, args| commands::simple(vm, args, "ZREVRANK", "kv", Reply::Count);
    "zscore" = "public function zScore(string $key, mixed $member): Redis|float|false" => |vm, args| commands::simple(vm, args, "ZSCORE", "kv", Reply::Float);
    "zscan" = "public function zscan(string $key, string|int|null &$iterator, ?string $pattern = null, int $count = 0): Redis|array|false" => |vm, args| commands::scan(vm, args, "ZSCAN");
    "psubscribe" = "public function psubscribe(array $patterns, callable $cb): bool" => |vm, args| pubsub::subscribe(vm, args, "PSUBSCRIBE", 1);
    "subscribe" = "public function subscribe(array $channels, callable $cb): bool" => |vm, args| pubsub::subscribe(vm, args, "SUBSCRIBE", 0);
    "ssubscribe" = "public function ssubscribe(array $channels, callable $cb): bool" => |vm, args| pubsub::subscribe(vm, args, "SSUBSCRIBE", 2);
    "punsubscribe" = "public function punsubscribe(array $patterns): Redis|array|bool" => |vm, args| pubsub::unsubscribe(vm, args, "PUNSUBSCRIBE", 1);
    "unsubscribe" = "public function unsubscribe(array $channels): Redis|array|bool" => |vm, args| pubsub::unsubscribe(vm, args, "UNSUBSCRIBE", 0);
    "sunsubscribe" = "public function sunsubscribe(array $channels): Redis|array|bool" => |vm, args| pubsub::unsubscribe(vm, args, "SUNSUBSCRIBE", 2);
    "bitcount" = "public function bitcount(string $key, int $start = 0, int $end = -1, bool $bybit = false): Redis|int|false" => |vm, args| commands::dispatch(vm, args, "BITCOUNT");
    "client" = "public function client(string $opt, mixed ...$args): mixed" => admin::client_command;
    "command" = "public function command(?string $opt = null, mixed ...$args): mixed" => admin::command;
    "config" = "public function config(string $operation, array|string|null $key_or_settings = null, ?string $value = null): mixed" => |vm, args| commands::dispatch(vm, args, "CONFIG");
    "getex" = "public function getEx(string $key, array $options = []): Redis|string|bool" => |vm, args| commands::dispatch(vm, args, "GETEX");
    "hmget" = "public function hMget(string $key, array $fields): Redis|array|false" => |vm, args| commands::dispatch(vm, args, "HMGET");
    "info" = "public function info(string ...$sections): Redis|array|false" => |vm, args| commands::simple(vm, args, "INFO", "S", Reply::Info);
    "linsert" = "public function lInsert(string $key, string $pos, mixed $pivot, mixed $value)" => |vm, args| commands::simple(vm, args, "LINSERT", "ksvv", Reply::Count);
    "lmove" = "public function lMove(string $src, string $dst, string $wherefrom, string $whereto): Redis|string|false" => |vm, args| commands::simple(vm, args, "LMOVE", "kkss", Reply::Data);
    "blmove" = "public function blmove(string $src, string $dst, string $wherefrom, string $whereto, float $timeout): Redis|string|false" => |vm, args| commands::simple(vm, args, "BLMOVE", "kksss", Reply::Data);
    "lrem" = "public function lrem(string $key, mixed $value, int $count = 0): Redis|int|false" => |vm, args| commands::dispatch(vm, args, "LREM");
    "saddarray" = "public function sAddArray(string $key, array $values): int" => |vm, args| commands::dispatch(vm, args, "SADDARRAY");
    "smismember" = "public function sMisMember(string $key, string $member, string ...$other_members): Redis|array|false" => |vm, args| commands::simple(vm, args, "SMISMEMBER", "kV", Reply::Strings);
    "spop" = "public function sPop(string $key, int $count = 0): Redis|array|string|false" => |vm, args| commands::simple(vm, args, "SPOP", "ks", Reply::Data);
    "srandmember" = "public function sRandMember(string $key, int $count = 0): mixed" => |vm, args| commands::simple(vm, args, "SRANDMEMBER", "ks", Reply::Data);
    "script" = "public function script(string $command, mixed ...$args): mixed" => |vm, args| commands::dispatch(vm, args, "SCRIPT");
    "zpopmax" = "public function zPopMax(string $key, ?int $count = null): Redis|array|false" => |vm, args| commands::simple(vm, args, "ZPOPMAX", "ks", Reply::Scores);
    "zpopmin" = "public function zPopMin(string $key, ?int $count = null): Redis|array|false" => |vm, args| commands::simple(vm, args, "ZPOPMIN", "ks", Reply::Scores);
    "zrangebylex" = "public function zRangeByLex(string $key, string $min, string $max, int $offset = -1, int $count = -1): Redis|array|false" => |vm, args| commands::dispatch(vm, args, "ZRANGEBYLEX");
    "zrangebyscore" = "public function zRangeByScore(string $key, string $start, string $end, array $options = []): Redis|array|false" => |vm, args| commands::dispatch(vm, args, "ZRANGEBYSCORE");
    "zrevrangebylex" = "public function zRevRangeByLex(string $key, string $max, string $min, int $offset = -1, int $count = -1): Redis|array|false" => |vm, args| commands::dispatch(vm, args, "ZREVRANGEBYLEX");
    "zrevrangebyscore" = "public function zRevRangeByScore(string $key, string $max, string $min, array|bool $options = []): Redis|array|false" => |vm, args| commands::dispatch(vm, args, "ZREVRANGEBYSCORE");
    "zdiff" = "public function zdiff(array $keys, ?array $options = null): Redis|array|false" => |vm, args| commands::dispatch(vm, args, "ZDIFF");
    "zdiffstore" = "public function zdiffstore(string $dst, array $keys): Redis|int|false" => |vm, args| commands::dispatch(vm, args, "ZDIFFSTORE");
    "zinter" = "public function zinter(array $keys, ?array $weights = null, ?array $options = null): Redis|array|false" => |vm, args| commands::dispatch(vm, args, "ZINTER");
    "zinterstore" = "public function zinterstore(string $dst, array $keys, ?array $weights = null, ?string $aggregate = null): Redis|int|false" => |vm, args| commands::dispatch(vm, args, "ZINTERSTORE");
    "zunion" = "public function zunion(array $keys, ?array $weights = null, ?array $options = null): Redis|array|false" => |vm, args| commands::dispatch(vm, args, "ZUNION");
    "zunionstore" = "public function zunionstore(string $dst, array $keys, ?array $weights = null, ?string $aggregate = null): Redis|int|false" => |vm, args| commands::dispatch(vm, args, "ZUNIONSTORE");
}
