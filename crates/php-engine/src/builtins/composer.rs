//! Experimental fast paths for the pinned Composer PHAR.

use std::rc::Rc;

use crate::array::ZArray;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

mod metadata;
mod repository;
mod schema;

pub(crate) fn patch_source(vm: &Vm, filename: &[u8], source: &[u8]) -> Option<Vec<u8>> {
    schema::patch_validator(vm, filename, source)
        .or_else(|| schema::patch_package_names(vm, filename, source))
        .or_else(|| metadata::patch_expander(vm, filename, source))
        .or_else(|| metadata::patch_repository_stability(vm, filename, source))
        .or_else(|| metadata::patch_stability(vm, filename, source))
        .or_else(|| metadata::patch_branch_alias(vm, filename, source))
        .or_else(|| repository::patch_repository(filename, source))
        .or_else(|| patch_cleaner(vm, filename, source))
}

pub(super) use metadata::{
    expand_metadata, has_no_branch_alias, is_stable_numeric_version, numeric_version_allowed,
};
pub(super) use schema::{accepts_package_name, simple_package_metadata, validate_manifest};

/// Add the optional native branch to the pinned PHAR method before parsing.
/// Keeping the injected source on the existing line preserves reflection and
/// diagnostics for the rest of the original class.
fn patch_cleaner(vm: &Vm, filename: &[u8], source: &[u8]) -> Option<Vec<u8>> {
    use sha2::{Digest, Sha256};

    const SOURCE_SHA256: [u8; 32] = [
        0xd5, 0x5d, 0x9c, 0x8a, 0xb4, 0x6f, 0x74, 0x98, 0x01, 0x14, 0xcd, 0x9b, 0x9b, 0xb3, 0xb7,
        0xfc, 0x39, 0xcb, 0x7c, 0x2e, 0x47, 0x31, 0x56, 0x8a, 0x0c, 0x7d, 0xbc, 0x22, 0xa4, 0x10,
        0xd8, 0xbe,
    ];
    if !filename.starts_with(b"phar://")
        || !filename.ends_with(b"/class-map-generator/src/PhpFileCleaner.php")
        || !vm
            .builtin_fns
            .contains_key(b"php_rs_composer_clean_source".as_slice())
        || Sha256::digest(source).as_slice() != SOURCE_SHA256
    {
        return None;
    }
    let entry = b"public function clean(): string\n{\n$clean = '';";
    let offset = memchr::memmem::find(source, entry)? + entry.len();
    let resume = b"$this->skipToPhp();\n$clean .= '<?';";
    let resume_offset = offset + memchr::memmem::find(&source[offset..], resume)?;
    let branch = concat!(
        " if ($this->index === 0 && \\function_exists('php_rs_composer_clean_source')",
        " && ($this->maxMatches > 1",
        " || ($this->maxMatches === 1 && self::$rejectChars === '?\"\\\'`</#cite'))) {",
        " $nativePrefix = \\php_rs_composer_clean_source($this->contents,",
        " $this->maxMatches === 1 ? self::$typeConfig : null, $this->rawContents);",
        " if (\\is_string($nativePrefix)) { $this->index = $this->len; return $nativePrefix; }",
        " if (\\is_array($nativePrefix)) { [$clean, $this->index] = $nativePrefix; }",
        " else { unset($nativePrefix); } }",
    );
    let mut patched = Vec::with_capacity(source.len() + branch.len());
    patched.extend_from_slice(&source[..offset]);
    patched.extend_from_slice(branch.as_bytes());
    patched.extend_from_slice(&source[offset..resume_offset]);
    patched.extend_from_slice(b"if (isset($nativePrefix)) { unset($nativePrefix); } else { ");
    patched.extend_from_slice(resume);
    patched.extend_from_slice(b" }");
    patched.extend_from_slice(&source[resume_offset + resume.len()..]);
    Some(patched)
}

const DECLARATIONS: [&[u8]; 4] = [b"class", b"interface", b"trait", b"enum"];

pub(super) fn clean_composer_source(_vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(Zval::Str(source)) = args.first() else {
        return Zval::Null;
    };
    let raw = !matches!(args.get(2), Some(Zval::Bool(false)));
    let stop_at_declaration = if let Some(Zval::Arr(config)) = args.get(1) {
        if !DECLARATIONS.iter().all(|name| {
            matches!(config.get_str(&name[..1]), Some(Zval::Arr(entry))
                if matches!(entry.get_int(0), Some(Zval::Str(actual)) if actual.as_bytes() == *name)
                && matches!(entry.get_int(1), Some(Zval::Long(len)) if *len == name.len() as i64))
        }) {
            return Zval::Null;
        }
        true
    } else {
        false
    };
    let Some((prefix, resume)) = clean(source, raw, stop_at_declaration) else {
        return Zval::Null;
    };
    let prefix = Zval::Str(ZStr::new(prefix));
    // Composer evaluates declaration candidates and heredoc markers at
    // their original byte offsets, using its regex and cursor state.
    let Some(index) = resume else {
        return prefix;
    };
    let mut result = ZArray::with_capacity(2);
    result.push(prefix);
    result.push(Zval::Long(index as i64));
    Zval::Arr(Rc::new(result))
}

fn clean(source: &[u8], raw: bool, stop_at_declaration: bool) -> Option<(Vec<u8>, Option<usize>)> {
    let mut cleaned = Vec::with_capacity(source.len());
    let mut index = 0;
    while index < source.len() {
        cleaned.extend_from_slice(b"<?");
        let Some(open) = memchr::memmem::find(&source[index..], b"<?") else {
            break;
        };
        index += open + 2;
        while index < source.len() {
            let byte = source[index];
            let next = source.get(index + 1).copied();
            match (byte, next) {
                (b'?', Some(b'>')) => {
                    cleaned.extend_from_slice(b"?>");
                    index += 2;
                    break;
                }
                (b'"' | b'\'' | b'`', _) => {
                    index = skip_string(source, index + 1, byte);
                    cleaned.extend_from_slice(b"null");
                }
                (b'<', Some(b'<')) if source.get(index + 2) == Some(&b'<') => {
                    return Some((cleaned, Some(index)));
                }
                (b'/', Some(b'*')) => {
                    index += 2;
                    // Composer's unterminated-comment path can advance its
                    // cursor past EOF. Leave that state to the original loop.
                    index += memchr::memmem::find(&source[index..], b"*/")? + 2;
                }
                (b'/', Some(b'/')) | (b'#', _) if byte == b'/' || (raw && next != Some(b'[')) => {
                    index = skip_line_comment(source, index, raw);
                }
                _ => {
                    if stop_at_declaration
                        && DECLARATIONS
                            .iter()
                            .any(|name| byte == name[0] && source[index..].starts_with(name))
                    {
                        return Some((cleaned, Some(index)));
                    }
                    cleaned.push(byte);
                    index += 1;
                }
            }
        }
    }
    Some((cleaned, None))
}

fn skip_string(source: &[u8], mut index: usize, delimiter: u8) -> usize {
    while let Some(next) = memchr::memchr2(delimiter, b'\\', &source[index..]) {
        index += next + 1;
        if source[index - 1] == delimiter {
            return index;
        }
        if source
            .get(index)
            .is_some_and(|byte| *byte == delimiter || *byte == b'\\')
        {
            index += 1;
        }
    }
    source.len()
}

fn skip_line_comment(source: &[u8], mut index: usize, raw: bool) -> usize {
    if !raw {
        return memchr::memchr2(b'\r', b'\n', &source[index..])
            .map_or(source.len(), |next| index + next);
    }

    while let Some(next) = memchr::memchr3(b'\r', b'\n', b'?', &source[index..]) {
        index += next;
        if source[index] != b'?' || source.get(index + 1) == Some(&b'>') {
            return index;
        }
        index += 1;
    }
    source.len()
}
