//! PECL maxminddb 1.15.0: `MaxMind\Db\Reader` over a pure Rust MMDB reader.
#![forbid(unsafe_code)]

mod cache;
mod db;
mod decode;
mod error;
mod ip;
mod php;

use crate::builtins::BuiltinClass;
use crate::builtins::classes::ObjectHandlers;
use crate::extension::{ClassDefinition, ExtensionDefinition, ProcessData};

use self::php::*;

const VERSION: &str = "1.15.0";

static READER_CLASS: BuiltinClass = BuiltinClass {
    no_clone: true,
    create: Some(create_reader),
    ..BuiltinClass::new(
        "maxmind\\db\\reader",
        &[
            ("__construct", reader_construct),
            ("close", reader_close),
            ("get", reader_get),
            ("getwithprefixlen", reader_get_with_prefix_len),
            ("metadata", reader_metadata),
        ],
    )
};

static METADATA_CLASS: BuiltinClass = BuiltinClass::new(
    "maxmind\\db\\reader\\metadata",
    &[("__construct", metadata_construct)],
);

static EXCEPTION_CLASS: BuiltinClass =
    BuiltinClass::new("maxmind\\db\\reader\\invaliddatabaseexception", &[]);

const CLASSES: &[ClassDefinition] = &[
    ClassDefinition {
        name: "MaxMind\\Db\\Reader",
        declaration: r#"namespace MaxMind\Db;
class Reader {
    public const MMDB_LIB_VERSION = "1.14.1";
    public function __construct(string $db_file) {}
    public function close() {}
    public function get(string $ip_address): mixed {}
    public function getWithPrefixLen(string $ip_address): ?array {}
    public function metadata() {}
}"#,
        handlers: &READER_CLASS,
        clone: None,
    },
    ClassDefinition {
        name: "MaxMind\\Db\\Reader\\Metadata",
        declaration: r#"namespace MaxMind\Db\Reader;
class Metadata {
    public $binaryFormatMajorVersion = null;
    public $binaryFormatMinorVersion = null;
    public $buildEpoch = null;
    public $databaseType = null;
    public $description = null;
    public $ipVersion = null;
    public $languages = null;
    public $nodeByteSize = null;
    public $nodeCount = null;
    public $recordSize = null;
    public $searchTreeSize = null;
    public function __construct(array $metadata) {}
}"#,
        handlers: &METADATA_CLASS,
        clone: None,
    },
    ClassDefinition {
        name: "MaxMind\\Db\\Reader\\InvalidDatabaseException",
        declaration: r#"namespace MaxMind\Db\Reader;
class InvalidDatabaseException extends \Exception {}"#,
        handlers: &EXCEPTION_CLASS,
        clone: None,
    },
];

static READER_HANDLERS: ObjectHandlers = ObjectHandlers {
    direct_methods: DIRECT,
    ..ObjectHandlers::NONE
};

static OBJECT_HANDLERS: &[(&BuiltinClass, &ObjectHandlers)] = &[(&READER_CLASS, &READER_HANDLERS)];

pub(super) const DEFINITION: ExtensionDefinition = ExtensionDefinition::new("maxminddb")
    .with_info(|_, _| {
        crate::builtins::ext_kit::info_rows(&[
            ("MaxMind DB Reader", "enabled"),
            ("maxminddb extension version", VERSION),
            ("libmaxminddb library version", "1.14.1 (bundled)"),
        ])
    })
    .with_version(|| VERSION)
    .with_classes(CLASSES)
    .with_object_handlers(OBJECT_HANDLERS)
    .with_process_init(|_| Ok(ProcessData::new(cache::DbCache::default)));
