//! PHP class, interface, and function declarations for ext-mongodb (2.1.x).

use crate::extension::{ClassDefinition, FunctionDefinition, NativeClassHandlers};

use super::bson_codec::*;
use super::bson_types::*;
use super::driver::*;
use super::exceptions::*;
use super::options::*;
use super::session_monitoring::*;

macro_rules! iface_def {
    ($name:literal, $lc:literal, $decl:literal) => {{
        static H: NativeClassHandlers = NativeClassHandlers::new($lc, &[]);
        ClassDefinition {
            name: $name,
            declaration: $decl,
            handlers: &H,
            clone: None,
        }
    }};
}

macro_rules! class_def {
    ($name:literal, $lc:literal, $decl:literal, create: $create:expr, clone: $clone:expr, no_new: $no_new:expr, methods: [$($m:literal => $h:expr),* $(,)?]) => {{
        static H: NativeClassHandlers = NativeClassHandlers {
            create: $create,
            no_new: $no_new,
            ..NativeClassHandlers::new($lc, &[$(($m, $h)),*])
        };
        ClassDefinition {
            name: $name,
            declaration: $decl,
            handlers: &H,
            clone: $clone,
        }
    }};
}

pub(super) static FUNCTIONS: &[FunctionDefinition] = &[
    FunctionDefinition {
        name: "MongoDB\\BSON\\fromPHP",
        declaration: "namespace MongoDB\\BSON; #[\\Deprecated] function fromPHP(array|object $value): string {}",
        handler: fn_from_php,
    },
    FunctionDefinition {
        name: "MongoDB\\BSON\\toPHP",
        declaration: "namespace MongoDB\\BSON; #[\\Deprecated] function toPHP(string $bson, ?array $typeMap = null): array|object {}",
        handler: fn_to_php,
    },
    FunctionDefinition {
        name: "MongoDB\\BSON\\fromJSON",
        declaration: "namespace MongoDB\\BSON; #[\\Deprecated] function fromJSON(string $json): string {}",
        handler: fn_from_json,
    },
    FunctionDefinition {
        name: "MongoDB\\BSON\\toCanonicalExtendedJSON",
        declaration: "namespace MongoDB\\BSON; #[\\Deprecated] function toCanonicalExtendedJSON(string $bson): string {}",
        handler: fn_to_canonical_extjson,
    },
    FunctionDefinition {
        name: "MongoDB\\BSON\\toRelaxedExtendedJSON",
        declaration: "namespace MongoDB\\BSON; #[\\Deprecated] function toRelaxedExtendedJSON(string $bson): string {}",
        handler: fn_to_relaxed_extjson,
    },
    FunctionDefinition {
        name: "MongoDB\\Driver\\Monitoring\\addSubscriber",
        declaration: "namespace MongoDB\\Driver\\Monitoring; function addSubscriber(Subscriber $subscriber): void {}",
        handler: fn_add_subscriber,
    },
    FunctionDefinition {
        name: "MongoDB\\Driver\\Monitoring\\removeSubscriber",
        declaration: "namespace MongoDB\\Driver\\Monitoring; function removeSubscriber(Subscriber $subscriber): void {}",
        handler: fn_remove_subscriber,
    },
];

pub(super) static CLASSES: &[ClassDefinition] = &[
    /* ---------- BSON Interfaces ---------- */
    iface_def!(
        "MongoDB\\BSON\\Type",
        "mongodb\\bson\\type",
        "namespace MongoDB\\BSON; interface Type {}"
    ),
    iface_def!(
        "MongoDB\\BSON\\Serializable",
        "mongodb\\bson\\serializable",
        "namespace MongoDB\\BSON; interface Serializable extends Type { public function bsonSerialize(): array|\\stdClass; }"
    ),
    iface_def!(
        "MongoDB\\BSON\\Unserializable",
        "mongodb\\bson\\unserializable",
        "namespace MongoDB\\BSON; interface Unserializable extends Type { public function bsonUnserialize(array $data): void; }"
    ),
    iface_def!(
        "MongoDB\\BSON\\Persistable",
        "mongodb\\bson\\persistable",
        "namespace MongoDB\\BSON; interface Persistable extends Serializable, Unserializable {}"
    ),
    iface_def!(
        "MongoDB\\BSON\\ObjectIdInterface",
        "mongodb\\bson\\objectidinterface",
        "namespace MongoDB\\BSON; interface ObjectIdInterface { public function getTimestamp(): int; public function __toString(): string; }"
    ),
    iface_def!(
        "MongoDB\\BSON\\UTCDateTimeInterface",
        "mongodb\\bson\\utcdatetimeinterface",
        "namespace MongoDB\\BSON; interface UTCDateTimeInterface { public function toDateTime(): \\DateTime; public function toDateTimeImmutable(): \\DateTimeImmutable; public function __toString(): string; }"
    ),
    iface_def!(
        "MongoDB\\BSON\\Decimal128Interface",
        "mongodb\\bson\\decimal128interface",
        "namespace MongoDB\\BSON; interface Decimal128Interface { public function __toString(): string; }"
    ),
    iface_def!(
        "MongoDB\\BSON\\BinaryInterface",
        "mongodb\\bson\\binaryinterface",
        "namespace MongoDB\\BSON; interface BinaryInterface { public function getData(): string; public function getType(): int; public function __toString(): string; }"
    ),
    iface_def!(
        "MongoDB\\BSON\\RegexInterface",
        "mongodb\\bson\\regexinterface",
        "namespace MongoDB\\BSON; interface RegexInterface { public function getPattern(): string; public function getFlags(): string; public function __toString(): string; }"
    ),
    iface_def!(
        "MongoDB\\BSON\\TimestampInterface",
        "mongodb\\bson\\timestampinterface",
        "namespace MongoDB\\BSON; interface TimestampInterface { public function getIncrement(): int; public function getTimestamp(): int; public function __toString(): string; }"
    ),
    iface_def!(
        "MongoDB\\BSON\\JavascriptInterface",
        "mongodb\\bson\\javascriptinterface",
        "namespace MongoDB\\BSON; interface JavascriptInterface { public function getCode(): string; public function getScope(): ?object; public function __toString(): string; }"
    ),
    iface_def!(
        "MongoDB\\BSON\\MinKeyInterface",
        "mongodb\\bson\\minkeyinterface",
        "namespace MongoDB\\BSON; interface MinKeyInterface {}"
    ),
    iface_def!(
        "MongoDB\\BSON\\MaxKeyInterface",
        "mongodb\\bson\\maxkeyinterface",
        "namespace MongoDB\\BSON; interface MaxKeyInterface {}"
    ),
    /* ---------- BSON Value Classes ---------- */
    class_def!(
        "MongoDB\\BSON\\ObjectId",
        "mongodb\\bson\\objectid",
        "namespace MongoDB\\BSON; final class ObjectId implements Type, ObjectIdInterface, \\JsonSerializable, \\Stringable {
            public function __construct(?string $id = null) {}
            public function getTimestamp(): int {}
            public function __toString(): string {}
            public function __debugInfo(): array {}
            public function jsonSerialize(): mixed {}
            public function __serialize(): array {}
            public function __unserialize(array $data): void {}
        }",
        create: Some(create_oid),
        clone: Some(clone_oid),
        no_new: false,
        methods: [
            "__construct" => oid_construct,
            "gettimestamp" => oid_get_timestamp,
            "__tostring" => oid_to_string,
            "__debuginfo" => oid_debug_info,
            "jsonserialize" => oid_json_serialize,
            "__serialize" => oid_serialize,
            "__unserialize" => oid_unserialize,
        ]
    ),
    class_def!(
        "MongoDB\\BSON\\UTCDateTime",
        "mongodb\\bson\\utcdatetime",
        "namespace MongoDB\\BSON; final class UTCDateTime implements Type, UTCDateTimeInterface, \\JsonSerializable, \\Stringable {
            public function __construct(int|float|string|Int64|\\DateTimeInterface|null $milliseconds = null) {}
            public function toDateTime(): \\DateTime {}
            public function toDateTimeImmutable(): \\DateTimeImmutable {}
            public function __toString(): string {}
            public function __debugInfo(): array {}
            public function jsonSerialize(): mixed {}
            public function __serialize(): array {}
            public function __unserialize(array $data): void {}
        }",
        create: Some(create_utcdatetime),
        clone: Some(clone_utcdatetime),
        no_new: false,
        methods: [
            "__construct" => utcdatetime_construct,
            "todatetime" => utcdatetime_to_datetime,
            "todatetimeimmutable" => utcdatetime_to_datetime_immutable,
            "__tostring" => utcdatetime_to_string,
            "__debuginfo" => utcdatetime_debug_info,
            "jsonserialize" => utcdatetime_json_serialize,
            "__serialize" => utcdatetime_serialize,
            "__unserialize" => utcdatetime_unserialize,
        ]
    ),
    class_def!(
        "MongoDB\\BSON\\Decimal128",
        "mongodb\\bson\\decimal128",
        "namespace MongoDB\\BSON; final class Decimal128 implements Type, Decimal128Interface, \\JsonSerializable, \\Stringable {
            public function __construct(string $value) {}
            public function __toString(): string {}
            public function __debugInfo(): array {}
            public function jsonSerialize(): mixed {}
            public function __serialize(): array {}
            public function __unserialize(array $data): void {}
        }",
        create: Some(create_decimal128),
        clone: Some(clone_decimal128),
        no_new: false,
        methods: [
            "__construct" => decimal128_construct,
            "__tostring" => decimal128_to_string,
            "__debuginfo" => decimal128_debug_info,
            "jsonserialize" => decimal128_json_serialize,
            "__serialize" => decimal128_serialize,
            "__unserialize" => decimal128_unserialize,
        ]
    ),
    class_def!(
        "MongoDB\\BSON\\Int64",
        "mongodb\\bson\\int64",
        "namespace MongoDB\\BSON; final class Int64 implements Type, \\JsonSerializable, \\Stringable {
            public function __construct(int|string $value) {}
            public function __toString(): string {}
            public function __debugInfo(): array {}
            public function jsonSerialize(): mixed {}
            public function __serialize(): array {}
            public function __unserialize(array $data): void {}
        }",
        create: Some(create_int64),
        clone: Some(clone_int64),
        no_new: false,
        methods: [
            "__construct" => int64_construct,
            "__tostring" => int64_to_string,
            "__debuginfo" => int64_debug_info,
            "jsonserialize" => int64_json_serialize,
            "__serialize" => int64_serialize,
            "__unserialize" => int64_unserialize,
        ]
    ),
    class_def!(
        "MongoDB\\BSON\\Binary",
        "mongodb\\bson\\binary",
        "namespace MongoDB\\BSON; final class Binary implements Type, BinaryInterface, \\JsonSerializable, \\Stringable {
            public const int TYPE_GENERIC = 0;
            public const int TYPE_FUNCTION = 1;
            public const int TYPE_OLD_BINARY = 2;
            public const int TYPE_OLD_UUID = 3;
            public const int TYPE_UUID = 4;
            public const int TYPE_MD5 = 5;
            public const int TYPE_ENCRYPTED = 6;
            public const int TYPE_COLUMN = 7;
            public const int TYPE_SENSITIVE = 8;
            public const int TYPE_VECTOR = 9;
            public const int TYPE_USER_DEFINED = 128;
            public function __construct(string $data, int $type = self::TYPE_GENERIC) {}
            public function getData(): string {}
            public function getType(): int {}
            public function __toString(): string {}
            public function __debugInfo(): array {}
            public function jsonSerialize(): mixed {}
            public function __serialize(): array {}
            public function __unserialize(array $data): void {}
        }",
        create: Some(create_binary),
        clone: Some(clone_binary),
        no_new: false,
        methods: [
            "__construct" => binary_construct,
            "getdata" => binary_get_data,
            "gettype" => binary_get_type,
            "__tostring" => binary_to_string,
            "__debuginfo" => binary_debug_info,
            "jsonserialize" => binary_json_serialize,
            "__serialize" => binary_serialize,
            "__unserialize" => binary_unserialize,
        ]
    ),
    class_def!(
        "MongoDB\\BSON\\Regex",
        "mongodb\\bson\\regex",
        "namespace MongoDB\\BSON; final class Regex implements Type, RegexInterface, \\JsonSerializable, \\Stringable {
            public function __construct(string $pattern, string $flags = '') {}
            public function getPattern(): string {}
            public function getFlags(): string {}
            public function __toString(): string {}
            public function __debugInfo(): array {}
            public function jsonSerialize(): mixed {}
            public function __serialize(): array {}
            public function __unserialize(array $data): void {}
        }",
        create: Some(create_regex),
        clone: Some(clone_regex),
        no_new: false,
        methods: [
            "__construct" => regex_construct,
            "getpattern" => regex_get_pattern,
            "getflags" => regex_get_flags,
            "__tostring" => regex_to_string,
            "__debuginfo" => regex_debug_info,
            "jsonserialize" => regex_json_serialize,
            "__serialize" => regex_serialize,
            "__unserialize" => regex_unserialize,
        ]
    ),
    class_def!(
        "MongoDB\\BSON\\Timestamp",
        "mongodb\\bson\\timestamp",
        "namespace MongoDB\\BSON; final class Timestamp implements Type, TimestampInterface, \\JsonSerializable, \\Stringable {
            public function __construct(int|string $increment, int|string $timestamp) {}
            public function getIncrement(): int {}
            public function getTimestamp(): int {}
            public function __toString(): string {}
            public function __debugInfo(): array {}
            public function jsonSerialize(): mixed {}
            public function __serialize(): array {}
            public function __unserialize(array $data): void {}
        }",
        create: Some(create_timestamp),
        clone: Some(clone_timestamp),
        no_new: false,
        methods: [
            "__construct" => timestamp_construct,
            "getincrement" => timestamp_get_increment,
            "gettimestamp" => timestamp_get_timestamp,
            "__tostring" => timestamp_to_string,
            "__debuginfo" => timestamp_debug_info,
            "jsonserialize" => timestamp_json_serialize,
            "__serialize" => timestamp_serialize,
            "__unserialize" => timestamp_unserialize,
        ]
    ),
    class_def!(
        "MongoDB\\BSON\\Javascript",
        "mongodb\\bson\\javascript",
        "namespace MongoDB\\BSON; final class Javascript implements Type, JavascriptInterface, \\JsonSerializable, \\Stringable {
            public function __construct(string $code, array|object|null $scope = null) {}
            public function getCode(): string {}
            public function getScope(): ?object {}
            public function __toString(): string {}
            public function __debugInfo(): array {}
            public function jsonSerialize(): mixed {}
            public function __serialize(): array {}
            public function __unserialize(array $data): void {}
        }",
        create: Some(create_javascript),
        clone: Some(clone_javascript),
        no_new: false,
        methods: [
            "__construct" => javascript_construct,
            "getcode" => javascript_get_code,
            "getscope" => javascript_get_scope,
            "__tostring" => javascript_to_string,
            "__debuginfo" => javascript_debug_info,
            "jsonserialize" => javascript_json_serialize,
            "__serialize" => javascript_serialize,
            "__unserialize" => javascript_unserialize,
        ]
    ),
    class_def!(
        "MongoDB\\BSON\\MinKey",
        "mongodb\\bson\\minkey",
        "namespace MongoDB\\BSON; final class MinKey implements Type, MinKeyInterface, \\JsonSerializable {
            public function __debugInfo(): array {}
            public function jsonSerialize(): mixed {}
            public function __serialize(): array {}
            public function __unserialize(array $data): void {}
        }",
        create: Some(create_minkey),
        clone: Some(clone_minkey),
        no_new: false,
        methods: [
            "__debuginfo" => empty_array,
            "jsonserialize" => minkey_json_serialize,
            "__serialize" => empty_array,
            "__unserialize" => noop_unserialize,
        ]
    ),
    class_def!(
        "MongoDB\\BSON\\MaxKey",
        "mongodb\\bson\\maxkey",
        "namespace MongoDB\\BSON; final class MaxKey implements Type, MaxKeyInterface, \\JsonSerializable {
            public function __debugInfo(): array {}
            public function jsonSerialize(): mixed {}
            public function __serialize(): array {}
            public function __unserialize(array $data): void {}
        }",
        create: Some(create_maxkey),
        clone: Some(clone_maxkey),
        no_new: false,
        methods: [
            "__debuginfo" => empty_array,
            "jsonserialize" => maxkey_json_serialize,
            "__serialize" => empty_array,
            "__unserialize" => noop_unserialize,
        ]
    ),
    class_def!(
        "MongoDB\\BSON\\Iterator",
        "mongodb\\bson\\iterator",
        "namespace MongoDB\\BSON; final class Iterator implements \\Iterator {
            public function current(): mixed {}
            public function key(): string|int|null {}
            public function next(): void {}
            public function rewind(): void {}
            public function valid(): bool {}
        }",
        create: Some(create_iterator),
        clone: None,
        no_new: true,
        methods: [
            "current" => iter_current,
            "key" => iter_key,
            "next" => iter_next,
            "rewind" => iter_rewind,
            "valid" => iter_valid,
        ]
    ),
    class_def!(
        "MongoDB\\BSON\\Document",
        "mongodb\\bson\\document",
        "namespace MongoDB\\BSON; final class Document implements Type, \\ArrayAccess, \\IteratorAggregate, \\Stringable {
            public static function fromPHP(array|object $value): self {}
            public static function fromBSON(string $bson): self {}
            public static function fromJSON(string $json): self {}
            public function toPHP(?array $typeMap = null): array|object {}
            public function toCanonicalExtendedJSON(): string {}
            public function toRelaxedExtendedJSON(): string {}
            public function get(string $key): mixed {}
            public function has(string $key): bool {}
            public function getIterator(): Iterator {}
            public function offsetExists(mixed $offset): bool {}
            public function offsetGet(mixed $offset): mixed {}
            public function offsetSet(mixed $offset, mixed $value): void {}
            public function offsetUnset(mixed $offset): void {}
            public function __toString(): string {}
            public function __debugInfo(): array {}
            public function __serialize(): array {}
            public function __unserialize(array $data): void {}
        }",
        create: Some(create_document),
        clone: Some(clone_document),
        no_new: true,
        methods: [
            "fromphp" => document_from_php,
            "frombson" => document_from_bson,
            "fromjson" => document_from_json,
            "tophp" => doc_to_php,
            "tocanonicalextendedjson" => doc_to_canonical_extjson,
            "torelaxedextendedjson" => doc_to_relaxed_extjson,
            "get" => doc_get,
            "has" => doc_has,
            "getiterator" => doc_get_iterator,
            "offsetexists" => doc_has,
            "offsetget" => doc_get,
            "offsetset" => doc_offset_set,
            "offsetunset" => doc_offset_unset,
            "__tostring" => doc_to_string,
            "__debuginfo" => doc_debug_info,
            "__serialize" => doc_serialize,
            "__unserialize" => doc_unserialize,
        ]
    ),
    class_def!(
        "MongoDB\\BSON\\PackedArray",
        "mongodb\\bson\\packedarray",
        "namespace MongoDB\\BSON; final class PackedArray implements Type, \\ArrayAccess, \\IteratorAggregate, \\Stringable {
            public static function fromPHP(array $value): self {}
            public static function fromBSON(string $bson): self {}
            public static function fromJSON(string $json): self {}
            public function toPHP(?array $typeMap = null): array|object {}
            public function toCanonicalExtendedJSON(): string {}
            public function toRelaxedExtendedJSON(): string {}
            public function get(int $index): mixed {}
            public function has(int $index): bool {}
            public function getIterator(): Iterator {}
            public function offsetExists(mixed $offset): bool {}
            public function offsetGet(mixed $offset): mixed {}
            public function offsetSet(mixed $offset, mixed $value): void {}
            public function offsetUnset(mixed $offset): void {}
            public function __toString(): string {}
            public function __debugInfo(): array {}
            public function __serialize(): array {}
            public function __unserialize(array $data): void {}
        }",
        create: Some(create_packed_array),
        clone: Some(clone_document),
        no_new: true,
        methods: [
            "fromphp" => packed_array_from_php,
            "frombson" => packed_array_from_bson,
            "fromjson" => packed_array_from_json,
            "tophp" => doc_to_php,
            "tocanonicalextendedjson" => doc_to_canonical_extjson,
            "torelaxedextendedjson" => doc_to_relaxed_extjson,
            "get" => doc_get,
            "has" => doc_has,
            "getiterator" => doc_get_iterator,
            "offsetexists" => doc_has,
            "offsetget" => doc_get,
            "offsetset" => doc_offset_set,
            "offsetunset" => doc_offset_unset,
            "__tostring" => doc_to_string,
            "__debuginfo" => doc_debug_info,
            "__serialize" => doc_serialize,
            "__unserialize" => doc_unserialize,
        ]
    ),
    /* ---------- Driver Option Classes ---------- */
    class_def!(
        "MongoDB\\Driver\\ReadPreference",
        "mongodb\\driver\\readpreference",
        "namespace MongoDB\\Driver; final class ReadPreference implements \\MongoDB\\BSON\\Serializable {
            public const string PRIMARY = 'primary';
            public const string PRIMARY_PREFERRED = 'primaryPreferred';
            public const string SECONDARY = 'secondary';
            public const string SECONDARY_PREFERRED = 'secondaryPreferred';
            public const string NEAREST = 'nearest';
            public const int NO_MAX_STALENESS = -1;
            public const int SMALLEST_MAX_STALENESS_SECONDS = 90;
            public function __construct(string $mode, ?array $tagSets = null, ?array $options = null) {}
            public function getModeString(): string {}
            public function getTagSets(): array {}
            public function getMaxStalenessSeconds(): int {}
            public function getHedge(): ?object {}
            public function bsonSerialize(): \\stdClass {}
            public function __debugInfo(): array {}
            public function __serialize(): array {}
            public function __unserialize(array $data): void {}
        }",
        create: Some(create_read_preference),
        clone: Some(clone_read_preference),
        no_new: false,
        methods: [
            "__construct" => rp_construct,
            "getmodestring" => rp_get_mode_string,
            "gettagsets" => rp_get_tag_sets,
            "getmaxstalenessseconds" => rp_get_max_staleness,
            "gethedge" => rp_get_hedge,
            "bsonserialize" => rp_bson_serialize,
            "__debuginfo" => rp_debug_info,
            "__serialize" => rp_serialize,
            "__unserialize" => rp_unserialize,
        ]
    ),
    class_def!(
        "MongoDB\\Driver\\ReadConcern",
        "mongodb\\driver\\readconcern",
        "namespace MongoDB\\Driver; final class ReadConcern implements \\MongoDB\\BSON\\Serializable {
            public const string LOCAL = 'local';
            public const string MAJORITY = 'majority';
            public const string LINEARIZABLE = 'linearizable';
            public const string AVAILABLE = 'available';
            public const string SNAPSHOT = 'snapshot';
            public function __construct(?string $level = null) {}
            public function getLevel(): ?string {}
            public function isDefault(): bool {}
            public function bsonSerialize(): \\stdClass {}
            public function __debugInfo(): array {}
            public function __serialize(): array {}
            public function __unserialize(array $data): void {}
        }",
        create: Some(create_read_concern),
        clone: Some(clone_read_concern),
        no_new: false,
        methods: [
            "__construct" => rc_construct,
            "getlevel" => rc_get_level,
            "isdefault" => rc_is_default,
            "bsonserialize" => rc_bson_serialize,
            "__debuginfo" => rc_debug_info,
            "__serialize" => rc_serialize,
            "__unserialize" => rc_unserialize,
        ]
    ),
    class_def!(
        "MongoDB\\Driver\\WriteConcern",
        "mongodb\\driver\\writeconcern",
        "namespace MongoDB\\Driver; final class WriteConcern implements \\MongoDB\\BSON\\Serializable {
            public const string MAJORITY = 'majority';
            public function __construct(int|string $w, ?int $wtimeout = null, ?bool $journal = null) {}
            public function getW(): string|int|null {}
            public function getWtimeout(): int {}
            public function getJournal(): ?bool {}
            public function isDefault(): bool {}
            public function bsonSerialize(): \\stdClass {}
            public function __debugInfo(): array {}
            public function __serialize(): array {}
            public function __unserialize(array $data): void {}
        }",
        create: Some(create_write_concern),
        clone: Some(clone_write_concern),
        no_new: false,
        methods: [
            "__construct" => wc_construct,
            "getw" => wc_get_w,
            "getwtimeout" => wc_get_wtimeout,
            "getjournal" => wc_get_journal,
            "isdefault" => wc_is_default,
            "bsonserialize" => wc_bson_serialize,
            "__debuginfo" => wc_debug_info,
            "__serialize" => wc_serialize,
            "__unserialize" => wc_unserialize,
        ]
    ),
    class_def!(
        "MongoDB\\Driver\\ServerApi",
        "mongodb\\driver\\serverapi",
        "namespace MongoDB\\Driver; final class ServerApi implements \\MongoDB\\BSON\\Serializable {
            public const string V1 = '1';
            public function __construct(string $version, ?bool $strict = null, ?bool $deprecationErrors = null) {}
            public function bsonSerialize(): \\stdClass {}
            public function __debugInfo(): array {}
            public function __serialize(): array {}
            public function __unserialize(array $data): void {}
        }",
        create: Some(create_server_api),
        clone: Some(clone_server_api),
        no_new: false,
        methods: [
            "__construct" => server_api_construct,
            "bsonserialize" => server_api_bson_serialize,
            "__debuginfo" => server_api_debug_info,
            "__serialize" => server_api_serialize,
            "__unserialize" => server_api_unserialize,
        ]
    ),
    /* ---------- Driver Core Classes ---------- */
    iface_def!(
        "MongoDB\\Driver\\CursorInterface",
        "mongodb\\driver\\cursorinterface",
        "namespace MongoDB\\Driver; interface CursorInterface extends \\Iterator {
            public function getId(): \\MongoDB\\BSON\\Int64;
            public function getServer(): Server;
            public function isDead(): bool;
            public function setTypeMap(array $typemap): void;
            public function toArray(): array;
        }"
    ),
    class_def!(
        "MongoDB\\Driver\\Command",
        "mongodb\\driver\\command",
        "namespace MongoDB\\Driver; /** @not-serializable */ final class Command {
            public function __construct(array|object $document, ?array $commandOptions = null) {}
            public function __debugInfo(): array {}
        }",
        create: Some(create_command),
        clone: None,
        no_new: false,
        methods: [
            "__construct" => command_construct,
            "__debuginfo" => command_debug_info,
        ]
    ),
    class_def!(
        "MongoDB\\Driver\\Query",
        "mongodb\\driver\\query",
        "namespace MongoDB\\Driver; /** @not-serializable */ final class Query {
            public function __construct(array|object $filter, ?array $queryOptions = null) {}
            public function __debugInfo(): array {}
        }",
        create: Some(create_query),
        clone: None,
        no_new: false,
        methods: [
            "__construct" => query_construct,
            "__debuginfo" => query_debug_info,
        ]
    ),
    class_def!(
        "MongoDB\\Driver\\BulkWrite",
        "mongodb\\driver\\bulkwrite",
        "namespace MongoDB\\Driver; /** @not-serializable */ final class BulkWrite implements \\Countable {
            public function __construct(?array $options = null) {}
            public function insert(array|object $document): mixed {}
            public function update(array|object $filter, array|object $newObj, ?array $updateOptions = null): void {}
            public function delete(array|object $filter, ?array $deleteOptions = null): void {}
            public function count(): int {}
        }",
        create: Some(create_bulk_write),
        clone: None,
        no_new: false,
        methods: [
            "__construct" => bulk_construct,
            "insert" => bulk_insert,
            "update" => bulk_update,
            "delete" => bulk_delete,
            "count" => bulk_count,
        ]
    ),
    class_def!(
        "MongoDB\\Driver\\Cursor",
        "mongodb\\driver\\cursor",
        "namespace MongoDB\\Driver; /** @not-serializable */ final class Cursor implements CursorInterface {
            public function current(): array|object|null {}
            public function key(): int {}
            public function next(): void {}
            public function rewind(): void {}
            public function valid(): bool {}
            public function toArray(): array {}
            public function setTypeMap(array $typemap): void {}
            public function getId(): \\MongoDB\\BSON\\Int64 {}
            public function getServer(): Server {}
            public function isDead(): bool {}
        }",
        create: None,
        clone: None,
        no_new: true,
        methods: [
            "current" => cursor_current,
            "key" => cursor_key,
            "next" => cursor_next,
            "rewind" => cursor_rewind,
            "valid" => cursor_valid,
            "toarray" => cursor_to_array,
            "settypemap" => cursor_set_type_map,
            "getid" => cursor_get_id,
            "getserver" => cursor_get_server,
            "isdead" => cursor_is_dead,
        ]
    ),
    class_def!(
        "MongoDB\\Driver\\WriteError",
        "mongodb\\driver\\writeerror",
        "namespace MongoDB\\Driver; /** @not-serializable */ final class WriteError {
            public function getCode(): int {}
            public function getIndex(): int {}
            public function getMessage(): string {}
            public function getInfo(): ?object {}
        }",
        create: None,
        clone: None,
        no_new: true,
        methods: [
            "getcode" => we_get_code,
            "getindex" => we_get_index,
            "getmessage" => we_get_message,
            "getinfo" => we_get_info,
        ]
    ),
    class_def!(
        "MongoDB\\Driver\\WriteConcernError",
        "mongodb\\driver\\writeconcernerror",
        "namespace MongoDB\\Driver; /** @not-serializable */ final class WriteConcernError {
            public function getCode(): int {}
            public function getMessage(): string {}
            public function getInfo(): ?object {}
        }",
        create: None,
        clone: None,
        no_new: true,
        methods: [
            "getcode" => wce_get_code,
            "getmessage" => wce_get_message,
            "getinfo" => wce_get_info,
        ]
    ),
    class_def!(
        "MongoDB\\Driver\\WriteResult",
        "mongodb\\driver\\writeresult",
        "namespace MongoDB\\Driver; /** @not-serializable */ final class WriteResult {
            public function getInsertedCount(): ?int {}
            public function getMatchedCount(): ?int {}
            public function getModifiedCount(): ?int {}
            public function getDeletedCount(): ?int {}
            public function getUpsertedCount(): ?int {}
            public function getUpsertedIds(): array {}
            public function getWriteErrors(): array {}
            public function getWriteConcernError(): ?WriteConcernError {}
            public function getServer(): Server {}
            public function isAcknowledged(): bool {}
        }",
        create: None,
        clone: None,
        no_new: true,
        methods: [
            "getinsertedcount" => wr_get_inserted_count,
            "getmatchedcount" => wr_get_matched_count,
            "getmodifiedcount" => wr_get_modified_count,
            "getdeletedcount" => wr_get_deleted_count,
            "getupsertedcount" => wr_get_upserted_count,
            "getupsertedids" => wr_get_upserted_ids,
            "getwriteerrors" => wr_get_write_errors,
            "getwriteconcernerror" => wr_get_write_concern_error,
            "getserver" => wr_get_server,
            "isacknowledged" => wr_is_acknowledged,
        ]
    ),
    class_def!(
        "MongoDB\\Driver\\Server",
        "mongodb\\driver\\server",
        "namespace MongoDB\\Driver; /** @not-serializable */ final class Server {
            public const int TYPE_UNKNOWN = 0;
            public const int TYPE_STANDALONE = 1;
            public const int TYPE_MONGOS = 2;
            public const int TYPE_POSSIBLE_PRIMARY = 3;
            public const int TYPE_RS_PRIMARY = 4;
            public const int TYPE_RS_SECONDARY = 5;
            public const int TYPE_RS_ARBITER = 6;
            public const int TYPE_RS_OTHER = 7;
            public const int TYPE_RS_GHOST = 8;
            public const int TYPE_LOAD_BALANCER = 9;
            public function executeCommand(string $db, Command $command, array|ReadPreference|null $options = null): CursorInterface {}
            public function executeReadCommand(string $db, Command $command, ?array $options = null): CursorInterface {}
            public function executeWriteCommand(string $db, Command $command, ?array $options = null): CursorInterface {}
            public function executeReadWriteCommand(string $db, Command $command, ?array $options = null): CursorInterface {}
            public function executeQuery(string $namespace, Query $query, array|ReadPreference|null $options = null): CursorInterface {}
            public function executeBulkWrite(string $namespace, BulkWrite $bulk, array|WriteConcern|null $options = null): WriteResult {}
            public function getHost(): string {}
            public function getPort(): int {}
            public function getType(): int {}
            public function getInfo(): array {}
            public function getTags(): array {}
            public function getLatency(): ?int {}
            public function isPrimary(): bool {}
            public function isSecondary(): bool {}
            public function isArbiter(): bool {}
            public function isHidden(): bool {}
            public function isPassive(): bool {}
            public function isDelayed(): bool {}
            public function __debugInfo(): array {}
        }",
        create: None,
        clone: None,
        no_new: true,
        methods: [
            "executecommand" => server_execute_command,
            "executereadcommand" => server_execute_read_command,
            "executewritecommand" => server_execute_write_command,
            "executereadwritecommand" => server_execute_read_write_command,
            "executequery" => server_execute_query,
            "executebulkwrite" => server_execute_bulk_write,
            "gethost" => server_get_host,
            "getport" => server_get_port,
            "gettype" => server_get_type,
            "getinfo" => server_get_info,
            "gettags" => server_get_tags,
            "getlatency" => server_get_latency,
            "isprimary" => server_is_primary,
            "issecondary" => server_is_secondary,
            "isarbiter" => server_is_arbiter,
            "ishidden" => server_is_hidden,
            "ispassive" => server_is_passive,
            "isdelayed" => server_is_delayed,
            "__debuginfo" => server_debug_info,
        ]
    ),
    class_def!(
        "MongoDB\\Driver\\Session",
        "mongodb\\driver\\session",
        "namespace MongoDB\\Driver; /** @not-serializable */ final class Session {
            public const string TRANSACTION_NONE = 'none';
            public const string TRANSACTION_STARTING = 'starting';
            public const string TRANSACTION_IN_PROGRESS = 'in_progress';
            public const string TRANSACTION_COMMITTED = 'committed';
            public const string TRANSACTION_ABORTED = 'aborted';
            public function startTransaction(?array $options = null): void {}
            public function commitTransaction(): void {}
            public function abortTransaction(): void {}
            public function endSession(): void {}
            public function getLogicalSessionId(): object {}
            public function getClusterTime(): ?object {}
            public function advanceClusterTime(array|object $clusterTime): void {}
            public function getOperationTime(): ?\\MongoDB\\BSON\\Timestamp {}
            public function advanceOperationTime(\\MongoDB\\BSON\\Timestamp $operationTime): void {}
            public function isInTransaction(): bool {}
            public function getTransactionState(): string {}
            public function isDirty(): bool {}
            public function getServer(): ?Server {}
        }",
        create: None,
        clone: None,
        no_new: true,
        methods: [
            "starttransaction" => session_start_transaction,
            "committransaction" => session_commit_transaction,
            "aborttransaction" => session_abort_transaction,
            "endsession" => session_end_session,
            "getlogicalsessionid" => session_get_lsid,
            "getclustertime" => session_get_cluster_time,
            "advanceclustertime" => session_advance_cluster_time,
            "getoperationtime" => session_get_operation_time,
            "advanceoperationtime" => session_advance_operation_time,
            "isintransaction" => session_in_transaction,
            "gettransactionstate" => session_get_transaction_state,
            "isdirty" => session_is_dirty,
            "getserver" => session_get_server,
        ]
    ),
    class_def!(
        "MongoDB\\Driver\\Manager",
        "mongodb\\driver\\manager",
        "namespace MongoDB\\Driver; /** @not-serializable */ final class Manager {
            public function __construct(?string $uri = null, ?array $uriOptions = null, ?array $driverOptions = null) {}
            public function executeCommand(string $db, Command $command, array|ReadPreference|null $options = null): CursorInterface {}
            public function executeReadCommand(string $db, Command $command, ?array $options = null): CursorInterface {}
            public function executeWriteCommand(string $db, Command $command, ?array $options = null): CursorInterface {}
            public function executeReadWriteCommand(string $db, Command $command, ?array $options = null): CursorInterface {}
            public function executeQuery(string $namespace, Query $query, array|ReadPreference|null $options = null): CursorInterface {}
            public function executeBulkWrite(string $namespace, BulkWrite $bulk, array|WriteConcern|null $options = null): WriteResult {}
            public function selectServer(?ReadPreference $readPreference = null): Server {}
            public function getServers(): array {}
            public function getReadPreference(): ReadPreference {}
            public function getReadConcern(): ReadConcern {}
            public function getWriteConcern(): WriteConcern {}
            public function startSession(?array $options = null): Session {}
            public function addSubscriber(Monitoring\\Subscriber $subscriber): void {}
            public function removeSubscriber(Monitoring\\Subscriber $subscriber): void {}
            public function __debugInfo(): array {}
        }",
        create: Some(create_manager),
        clone: None,
        no_new: false,
        methods: [
            "__construct" => manager_construct,
            "executecommand" => manager_execute_command,
            "executereadcommand" => manager_execute_read_command,
            "executewritecommand" => manager_execute_write_command,
            "executereadwritecommand" => manager_execute_read_write_command,
            "executequery" => manager_execute_query,
            "executebulkwrite" => manager_execute_bulk_write,
            "selectserver" => manager_select_server,
            "getservers" => manager_get_servers,
            "getreadpreference" => manager_get_read_preference,
            "getreadconcern" => manager_get_read_concern,
            "getwriteconcern" => manager_get_write_concern,
            "startsession" => manager_start_session,
            "addsubscriber" => manager_add_subscriber,
            "removesubscriber" => manager_remove_subscriber,
            "__debuginfo" => manager_debug_info,
        ]
    ),
    /* ---------- Monitoring Interfaces & Events ---------- */
    iface_def!(
        "MongoDB\\Driver\\Monitoring\\Subscriber",
        "mongodb\\driver\\monitoring\\subscriber",
        "namespace MongoDB\\Driver\\Monitoring; interface Subscriber {}"
    ),
    iface_def!(
        "MongoDB\\Driver\\Monitoring\\CommandSubscriber",
        "mongodb\\driver\\monitoring\\commandsubscriber",
        "namespace MongoDB\\Driver\\Monitoring; interface CommandSubscriber extends Subscriber {
            public function commandStarted(CommandStartedEvent $event): void;
            public function commandSucceeded(CommandSucceededEvent $event): void;
            public function commandFailed(CommandFailedEvent $event): void;
        }"
    ),
    class_def!(
        "MongoDB\\Driver\\Monitoring\\CommandStartedEvent",
        "mongodb\\driver\\monitoring\\commandstartedevent",
        "namespace MongoDB\\Driver\\Monitoring; /** @not-serializable */ final class CommandStartedEvent {
            public function getCommand(): object {}
            public function getCommandName(): string {}
            public function getDatabaseName(): string {}
            public function getRequestId(): string {}
            public function getOperationId(): string {}
            public function getHost(): string {}
            public function getPort(): int {}
        }",
        create: None,
        clone: None,
        no_new: true,
        methods: [
            "getcommand" => ev_started_get_command,
            "getcommandname" => ev_started_get_command_name,
            "getdatabasename" => ev_started_get_database_name,
            "getrequestid" => ev_started_get_request_id,
            "getoperationid" => ev_started_get_operation_id,
            "gethost" => ev_started_get_host,
            "getport" => ev_started_get_port,
        ]
    ),
    class_def!(
        "MongoDB\\Driver\\Monitoring\\CommandSucceededEvent",
        "mongodb\\driver\\monitoring\\commandsucceededevent",
        "namespace MongoDB\\Driver\\Monitoring; /** @not-serializable */ final class CommandSucceededEvent {
            public function getReply(): object {}
            public function getCommandName(): string {}
            public function getDurationMicros(): int {}
            public function getRequestId(): string {}
            public function getOperationId(): string {}
            public function getHost(): string {}
            public function getPort(): int {}
        }",
        create: None,
        clone: None,
        no_new: true,
        methods: [
            "getreply" => ev_succeeded_get_reply,
            "getcommandname" => ev_succeeded_get_command_name,
            "getdurationmicros" => ev_succeeded_get_duration,
            "getrequestid" => ev_succeeded_get_request_id,
            "getoperationid" => ev_succeeded_get_operation_id,
            "gethost" => ev_succeeded_get_host,
            "getport" => ev_succeeded_get_port,
        ]
    ),
    class_def!(
        "MongoDB\\Driver\\Monitoring\\CommandFailedEvent",
        "mongodb\\driver\\monitoring\\commandfailedevent",
        "namespace MongoDB\\Driver\\Monitoring; /** @not-serializable */ final class CommandFailedEvent {
            public function getReply(): object {}
            public function getCommandName(): string {}
            public function getDurationMicros(): int {}
            public function getError(): \\Exception {}
            public function getRequestId(): string {}
            public function getOperationId(): string {}
            public function getHost(): string {}
            public function getPort(): int {}
        }",
        create: None,
        clone: None,
        no_new: true,
        methods: [
            "getreply" => ev_failed_get_reply,
            "getcommandname" => ev_failed_get_command_name,
            "getdurationmicros" => ev_failed_get_duration,
            "geterror" => ev_failed_get_error,
            "getrequestid" => ev_failed_get_request_id,
            "getoperationid" => ev_failed_get_operation_id,
            "gethost" => ev_failed_get_host,
            "getport" => ev_failed_get_port,
        ]
    ),
    /* ---------- Exception Hierarchy ---------- */
    iface_def!(
        "MongoDB\\Driver\\Exception\\Exception",
        "mongodb\\driver\\exception\\exception",
        "namespace MongoDB\\Driver\\Exception; interface Exception extends \\Throwable {}"
    ),
    class_def!(
        "MongoDB\\Driver\\Exception\\RuntimeException",
        "mongodb\\driver\\exception\\runtimeexception",
        "namespace MongoDB\\Driver\\Exception; class RuntimeException extends \\RuntimeException implements Exception {
            protected $errorLabels = null;
            public function hasErrorLabel(string $errorLabel): bool {}
        }",
        create: None,
        clone: None,
        no_new: false,
        methods: [
            "haserrorlabel" => runtime_has_error_label,
        ]
    ),
    class_def!(
        "MongoDB\\Driver\\Exception\\UnexpectedValueException",
        "mongodb\\driver\\exception\\unexpectedvalueexception",
        "namespace MongoDB\\Driver\\Exception; class UnexpectedValueException extends \\UnexpectedValueException implements Exception {}",
        create: None,
        clone: None,
        no_new: false,
        methods: []
    ),
    class_def!(
        "MongoDB\\Driver\\Exception\\InvalidArgumentException",
        "mongodb\\driver\\exception\\invalidargumentexception",
        "namespace MongoDB\\Driver\\Exception; class InvalidArgumentException extends \\InvalidArgumentException implements Exception {}",
        create: None,
        clone: None,
        no_new: false,
        methods: []
    ),
    class_def!(
        "MongoDB\\Driver\\Exception\\LogicException",
        "mongodb\\driver\\exception\\logicexception",
        "namespace MongoDB\\Driver\\Exception; class LogicException extends \\LogicException implements Exception {}",
        create: None,
        clone: None,
        no_new: false,
        methods: []
    ),
    class_def!(
        "MongoDB\\Driver\\Exception\\ConnectionException",
        "mongodb\\driver\\exception\\connectionexception",
        "namespace MongoDB\\Driver\\Exception; class ConnectionException extends RuntimeException {}",
        create: None,
        clone: None,
        no_new: false,
        methods: []
    ),
    class_def!(
        "MongoDB\\Driver\\Exception\\ConnectionTimeoutException",
        "mongodb\\driver\\exception\\connectiontimeoutexception",
        "namespace MongoDB\\Driver\\Exception; class ConnectionTimeoutException extends ConnectionException {}",
        create: None,
        clone: None,
        no_new: false,
        methods: []
    ),
    class_def!(
        "MongoDB\\Driver\\Exception\\AuthenticationException",
        "mongodb\\driver\\exception\\authenticationexception",
        "namespace MongoDB\\Driver\\Exception; class AuthenticationException extends ConnectionException {}",
        create: None,
        clone: None,
        no_new: false,
        methods: []
    ),
    class_def!(
        "MongoDB\\Driver\\Exception\\SSLConnectionException",
        "mongodb\\driver\\exception\\sslconnectionexception",
        "namespace MongoDB\\Driver\\Exception; class SSLConnectionException extends ConnectionException {}",
        create: None,
        clone: None,
        no_new: false,
        methods: []
    ),
    class_def!(
        "MongoDB\\Driver\\Exception\\ServerException",
        "mongodb\\driver\\exception\\serverexception",
        "namespace MongoDB\\Driver\\Exception; class ServerException extends RuntimeException {}",
        create: None,
        clone: None,
        no_new: false,
        methods: []
    ),
    class_def!(
        "MongoDB\\Driver\\Exception\\CommandException",
        "mongodb\\driver\\exception\\commandexception",
        "namespace MongoDB\\Driver\\Exception; class CommandException extends ServerException {
            protected $resultDocument = null;
            public function getResultDocument(): object {}
        }",
        create: None,
        clone: None,
        no_new: false,
        methods: [
            "getresultdocument" => command_get_result_document,
        ]
    ),
    class_def!(
        "MongoDB\\Driver\\Exception\\WriteException",
        "mongodb\\driver\\exception\\writeexception",
        "namespace MongoDB\\Driver\\Exception; abstract class WriteException extends ServerException {
            protected $writeResult = null;
            public function getWriteResult(): \\MongoDB\\Driver\\WriteResult {}
        }",
        create: None,
        clone: None,
        no_new: false,
        methods: [
            "getwriteresult" => write_get_write_result,
        ]
    ),
    class_def!(
        "MongoDB\\Driver\\Exception\\BulkWriteException",
        "mongodb\\driver\\exception\\bulkwriteexception",
        "namespace MongoDB\\Driver\\Exception; class BulkWriteException extends WriteException {}",
        create: None,
        clone: None,
        no_new: false,
        methods: []
    ),
    class_def!(
        "MongoDB\\Driver\\Exception\\ExecutionTimeoutException",
        "mongodb\\driver\\exception\\executiontimeoutexception",
        "namespace MongoDB\\Driver\\Exception; class ExecutionTimeoutException extends ServerException {}",
        create: None,
        clone: None,
        no_new: false,
        methods: []
    ),
    class_def!(
        "MongoDB\\Driver\\Exception\\EncryptionException",
        "mongodb\\driver\\exception\\encryptionexception",
        "namespace MongoDB\\Driver\\Exception; class EncryptionException extends RuntimeException {}",
        create: None,
        clone: None,
        no_new: false,
        methods: []
    ),
];
