//! Positive-only validation for Composer's pinned LAX manifest schema.

use std::sync::OnceLock;

use sha2::{Digest, Sha256};

use crate::vm::Vm;
use crate::zval::Zval;

const JSON_FILE_DIGEST: [u8; 32] =
    hex_digest("7b3635ca90c6f9530ef83ea710bc815aa4137fc67b89da56dfe63ff135faac53");
const SCHEMA_DIGEST: [u8; 32] =
    hex_digest("39cac7309375b805ea3897ae9a23cddbd7056eb7e94db64655c879259eebcd22");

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

pub(in crate::builtins) fn validate_manifest(_vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let [Zval::Str(manifest), Zval::Str(schema), ..] = args else {
        return Zval::Bool(false);
    };
    Zval::Bool(accepts_manifest(manifest, schema))
}

fn accepts_manifest(manifest: &[u8], schema: &[u8]) -> bool {
    if Sha256::digest(schema).as_slice() != SCHEMA_DIGEST {
        return false;
    }
    let Ok(manifest) = serde_json::from_slice::<serde_json::Value>(manifest) else {
        return false;
    };
    if !manifest.is_object() || !supported_values(&manifest) {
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
