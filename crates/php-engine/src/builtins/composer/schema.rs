//! Positive-only validation for Composer's pinned LAX manifest schema.

use std::sync::OnceLock;

use sha2::{Digest, Sha256};

use crate::array::Key;
use crate::builtins::pcre::{PHP_PCRE_NO_ERROR, ini_long};
use crate::vm::Vm;
use crate::zval::Zval;

const JSON_FILE_DIGEST: [u8; 32] =
    hex_digest("7b3635ca90c6f9530ef83ea710bc815aa4137fc67b89da56dfe63ff135faac53");
const SCHEMA_DIGEST: [u8; 32] =
    hex_digest("39cac7309375b805ea3897ae9a23cddbd7056eb7e94db64655c879259eebcd22");
const PACKAGE_LOADER_DIGEST: [u8; 32] =
    hex_digest("d57e58889291f1fb7286fefc7110845b10d27a17ceb2e49608bbd3c4d085cb8f");

const fn hex_digest(hex: &str) -> [u8; 32] {
    const fn decode(byte: u8) -> u8 {
        match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            _ => panic!("invalid digest"),
        }
    }
    let hex = hex.as_bytes();
    assert!(hex.len() == 64);
    let mut result = [0; 32];
    let mut i = 0;
    while i < result.len() {
        result[i] = decode(hex[2 * i]) << 4 | decode(hex[2 * i + 1]);
        i += 1;
    }
    result
}

pub(super) fn patch_validator(vm: &Vm, filename: &[u8], source: &[u8]) -> Option<Vec<u8>> {
    if !filename.starts_with(b"phar://")
        || !filename.ends_with(b"/Composer/Json/JsonFile.php")
        || !vm
            .builtin_fns
            .contains_key(b"php_rs_composer_validate_manifest".as_slice())
        || Sha256::digest(source).as_slice() != JSON_FILE_DIGEST
    {
        return None;
    }
    // Preserve the original source line and let Composer generate all errors.
    let target = b"return self::validateJsonSchema($this->path, $data, $schema, $schemaFile);";
    let offset = memchr::memmem::find(source, target)?;
    let branch = concat!(
        "if ($schemaFile === null && $schema === self::LAX_SCHEMA && \\is_object($data)",
        " && \\function_exists('php_rs_composer_validate_manifest')",
        " && \\function_exists('file_get_contents')",
        " && \\php_rs_composer_validate_manifest($content, @\\file_get_contents(self::COMPOSER_SCHEMA_PATH)))",
        " { return true; } ",
    );
    let mut patched = Vec::with_capacity(source.len() + branch.len());
    patched.extend_from_slice(&source[..offset]);
    patched.extend_from_slice(branch.as_bytes());
    patched.extend_from_slice(&source[offset..]);
    Some(patched)
}

pub(super) fn patch_package_names(vm: &Vm, filename: &[u8], source: &[u8]) -> Option<Vec<u8>> {
    if !filename.starts_with(b"phar://")
        || !filename.ends_with(b"/Composer/Package/Loader/ValidatingArrayLoader.php")
        || !vm
            .builtin_fns
            .contains_key(b"php_rs_composer_accepts_package_name".as_slice())
        || Sha256::digest(source).as_slice() != PACKAGE_LOADER_DIGEST
    {
        return None;
    }

    let entry = b"public static function hasPackageNamingError(string $name, bool $isLink = false): ?string\n{";
    let name_offset = memchr::memmem::find(source, entry)? + entry.len();
    let name_branch = concat!(
        r" if (\function_exists('php_rs_composer_accepts_package_name')",
        r" && \php_rs_composer_accepts_package_name($name)) { return null; }",
    );
    let metadata = memchr::memmem::find(source, b"$this->validateRegex('type',")?;
    let links = memchr::memmem::find(source, b"$unboundConstraint = new Constraint")?;
    let remaining_metadata = memchr::memmem::find(source, b"if ($this->validateArray('suggest')")?;
    let errors = memchr::memmem::find(source, b"if ($this->errors) {")?;
    let metadata_branch = concat!(
        r"$phpRsSimpleMetadata = \function_exists('php_rs_composer_simple_package_metadata')",
        r" && \php_rs_composer_simple_package_metadata($this->config); if (!$phpRsSimpleMetadata) { ",
    );
    // Keep the original version and link checks, their warnings, and the
    // delegation to the underlying loader.
    let mut patched =
        Vec::with_capacity(source.len() + name_branch.len() + metadata_branch.len() + 50);
    patched.extend_from_slice(&source[..metadata]);
    patched.extend_from_slice(metadata_branch.as_bytes());
    patched.extend_from_slice(&source[metadata..links]);
    patched.extend_from_slice(b"} ");
    patched.extend_from_slice(&source[links..remaining_metadata]);
    patched.extend_from_slice(b"if (!$phpRsSimpleMetadata) { ");
    patched.extend_from_slice(&source[remaining_metadata..errors]);
    patched.extend_from_slice(b"} ");
    patched.extend_from_slice(&source[errors..name_offset]);
    patched.extend_from_slice(name_branch.as_bytes());
    patched.extend_from_slice(&source[name_offset..]);
    Some(patched)
}

pub(in crate::builtins) fn simple_package_metadata(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(Zval::Arr(config)) = args.first() else {
        return Zval::Bool(false);
    };
    if !matches!(config.get_str(b"type"), Some(Zval::Str(kind))
        if matches!(kind.as_bytes(), b"library" | b"metapackage"))
        || !config.iter().all(|(key, _)| {
            matches!(key, Key::Str(field) if matches!(
                field.as_bytes(), b"name" | b"version" | b"type" | b"require"
                    | b"require-dev" | b"provide" | b"replace" | b"conflict"
            ))
        })
        || vm
            .ini
            .get(b"disable_functions".as_slice())
            .is_some_and(|value| !value.as_bytes().is_empty())
        || !ordinary_pcre_limits(vm)
    {
        return Zval::Bool(false);
    }
    vm.ext.preg_last_error = PHP_PCRE_NO_ERROR;
    Zval::Bool(true)
}

pub(in crate::builtins) fn accepts_package_name(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(Zval::Str(name)) = args.first() else {
        return Zval::Bool(false);
    };
    let name = name.as_bytes();
    if name.len() > 255 || name.ends_with(b".json") {
        return Zval::Bool(false);
    }
    let Some(separator) = memchr::memchr(b'/', name) else {
        return Zval::Bool(false);
    };
    if !normal_name_component(&name[..separator]) || !normal_name_component(&name[separator + 1..])
    {
        return Zval::Bool(false);
    }
    // Composer can report a PCRE error under restricted limits even for an
    // otherwise valid name. Use the limits the engine actually applies.
    if !ordinary_pcre_limits(vm) {
        return Zval::Bool(false);
    }
    vm.ext.preg_last_error = PHP_PCRE_NO_ERROR;
    Zval::Bool(true)
}

pub(super) fn ordinary_pcre_limits(vm: &Vm) -> bool {
    vm.builtin_fns.contains_key(b"preg_match".as_slice())
        && (ini_long(vm, b"pcre.backtrack_limit", 1_000_000) as u32) >= 1_000_000
        && (ini_long(vm, b"pcre.recursion_limit", 100_000) as u32) >= 100_000
}

fn normal_name_component(component: &[u8]) -> bool {
    if matches!(
        component,
        b"nul"
            | b"con"
            | b"prn"
            | b"aux"
            | [b'c', b'o', b'm', b'1'..=b'9']
            | [b'l', b'p', b't', b'1'..=b'9']
    ) {
        return false;
    }
    component
        .split(|byte| matches!(byte, b'-' | b'_' | b'.'))
        .all(|word| {
            !word.is_empty()
                && word
                    .iter()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

pub(in crate::builtins) fn validate_manifest(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let [Zval::Str(manifest), Zval::Str(schema), ..] = args else {
        return Zval::Bool(false);
    };
    // Composer's validator uses PCRE and other PHP builtins to load and
    // validate the schema. Keep its diagnostics when those calls are limited.
    Zval::Bool(
        ordinary_pcre_limits(vm)
            && !vm
                .ini
                .get(b"disable_functions".as_slice())
                .is_some_and(|value| !value.as_bytes().is_empty())
            && accepts_manifest(manifest, schema),
    )
}

fn accepts_manifest(manifest: &[u8], schema: &[u8]) -> bool {
    if Sha256::digest(schema).as_slice() != SCHEMA_DIGEST {
        return false;
    }
    let Ok(manifest) = serde_json::from_slice::<serde_json::Value>(manifest) else {
        return false;
    };
    let Some(fields) = manifest.as_object() else {
        return false;
    };
    if !fields
        .iter()
        .all(|(key, value)| supported_string(key) && supported_manifest_field(key, value))
    {
        return false;
    }

    static VALIDATOR: OnceLock<Option<jsonschema::Validator>> = OnceLock::new();
    let validator = VALIDATOR.get_or_init(|| {
        let _persistent = crate::mem::pause();
        let schema = serde_json::from_slice(schema).ok()?;
        jsonschema::draft4::options()
            .should_validate_formats(true)
            .with_format("uri", composer_uri)
            .build(&schema)
            .ok()
    });
    validator
        .as_ref()
        .is_some_and(|validator| validator.is_valid(&manifest))
}

// In the pinned schema these fields only check the JSON type, so Unicode
// cannot affect a pattern, format or string length check.
fn supported_manifest_field(key: &str, value: &serde_json::Value) -> bool {
    use serde_json::Value;
    match (key, value) {
        ("description", Value::String(value)) => !value.bytes().any(|byte| byte.is_ascii_control()),
        ("keywords", Value::Array(values)) => values.iter().all(|value| {
            value
                .as_str()
                .is_some_and(|value| !value.bytes().any(|byte| byte.is_ascii_control()))
        }),
        _ => supported_values(value),
    }
}

fn supported_values(value: &serde_json::Value) -> bool {
    use serde_json::Value;
    match value {
        Value::Number(number) => number.as_i64().is_some(),
        Value::String(value) => supported_string(value),
        Value::Array(values) => values.iter().all(supported_values),
        Value::Object(entries) => entries
            .iter()
            .all(|(key, value)| supported_string(key) && supported_values(value)),
        _ => true,
    }
}

fn supported_string(value: &str) -> bool {
    value.is_ascii() && !value.bytes().any(|byte| byte.is_ascii_control())
}

fn composer_uri(value: &str) -> bool {
    use regex::Regex;
    use std::sync::LazyLock;

    static HIERARCHICAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)\A[a-z][a-z0-9+.-]*://(?:[^:@/?#]+(?::[^@/?#]*)?@)?",
            r"([a-z0-9._~-]+|\[[a-f0-9:.]+\])(?::([0-9]{1,5}))?",
            r"(?:/[a-z0-9._~!$&'()*+,;=:@/%-]*)*(?:\?[^#]*)?(?:#.*)?\z",
        ))
        .unwrap()
    });
    static OPAQUE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\A(mailto|data|urn|news|tel|file):(.+)\z").unwrap());
    static MAILTO: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A[a-zA-Z0-9._%+-]+@[a-zA-Z0-9.-]+\.[a-zA-Z]{2,}\z").unwrap()
    });
    static NEWS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\A[a-z0-9]+(?:\.[a-z0-9]+)*\z").unwrap());
    static TEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A\+?[0-9.() -]+\z").unwrap());

    if !value.is_ascii() {
        return false;
    }
    if let Some(groups) = HIERARCHICAL.captures(value) {
        return !groups[1].contains("..")
            && groups.get(2).is_none_or(|port| {
                port.as_str() == "0" || port.as_str().parse::<u16>().is_ok_and(|n| n != 0)
            });
    }
    let Some(groups) = OPAQUE.captures(value) else {
        return false;
    };
    match groups[1].to_ascii_lowercase().as_str() {
        "mailto" => MAILTO.is_match(&groups[2]),
        "news" => NEWS.is_match(&groups[2]),
        "tel" => TEL.is_match(&groups[2]),
        _ => true,
    }
}
