//! Experimental fast path for the pinned Composer classmap scanner.

use std::rc::Rc;

use crate::array::ZArray;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

/// Add the optional native branch to the pinned PHAR method before parsing.
/// Keeping the injected source on the existing line preserves reflection and
/// diagnostics for the rest of the original class.
pub(crate) fn patch_cleaner(vm: &Vm, filename: &[u8], source: &[u8]) -> Option<Vec<u8>> {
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
        " if ($this->rawContents && $this->index === 0",
        " && \\function_exists('php_rs_composer_clean_source')) {",
        " if ($this->maxMatches > 1) {",
        " $native = \\php_rs_composer_clean_source($this->contents);",
        " if (\\is_string($native)) { $this->index = $this->len; return $native; }",
        " } elseif ($this->maxMatches === 1 && self::$rejectChars === '?\"\\\'`</#cite') {",
        " $nativePrefix = \\php_rs_composer_clean_source($this->contents, self::$typeConfig);",
        " if (\\is_array($nativePrefix)) { [$clean, $this->index] = $nativePrefix; }",
        " else { unset($nativePrefix); } } }",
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
    if memchr::memmem::find(source, b"<<<").is_some() {
        return Zval::Null;
    }
    if let Some(config) = args.get(1) {
        let Zval::Arr(config) = config else {
            return Zval::Null;
        };
        if !DECLARATIONS.iter().all(|name| {
            matches!(config.get_str(&name[..1]), Some(Zval::Arr(entry))
                if matches!(entry.get_int(0), Some(Zval::Str(actual)) if actual.as_bytes() == *name)
                && matches!(entry.get_int(1), Some(Zval::Long(len)) if *len == name.len() as i64))
        }) {
            return Zval::Null;
        }
        // Resume in PHP at the first possible declaration. Composer still
        // applies its configured regex at the original byte offset and owns
        // the subsequent state, including repeated calls on the same object.
        let (prefix, Some(index)) = clean(source, true) else {
            return Zval::Null;
        };
        let mut result = ZArray::with_capacity(2);
        result.push(Zval::Str(ZStr::new(prefix)));
        result.push(Zval::Long(index as i64));
        return Zval::Arr(Rc::new(result));
    }
    Zval::Str(ZStr::new(clean(source, false).0))
}

fn clean(source: &[u8], stop_at_declaration: bool) -> (Vec<u8>, Option<usize>) {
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
                    index += 1;
                    while let Some(&ch) = source.get(index) {
                        index += 1;
                        if ch == byte {
                            break;
                        }
                        if ch == b'\\'
                            && source
                                .get(index)
                                .is_some_and(|next| *next == byte || *next == b'\\')
                        {
                            index += 1;
                        }
                    }
                    cleaned.extend_from_slice(b"null");
                }
                (b'/', Some(b'*')) => {
                    index += 2;
                    index = memchr::memmem::find(&source[index..], b"*/")
                        .map_or(source.len(), |close| index + close + 2);
                }
                (b'/', Some(b'/')) | (b'#', _) if byte != b'#' || next != Some(b'[') => {
                    while let Some(&ch) = source.get(index) {
                        if matches!(ch, b'\r' | b'\n')
                            || (ch == b'?' && source.get(index + 1) == Some(&b'>'))
                        {
                            break;
                        }
                        index += 1;
                    }
                }
                _ => {
                    if stop_at_declaration
                        && DECLARATIONS
                            .iter()
                            .any(|name| byte == name[0] && source[index..].starts_with(name))
                    {
                        return (cleaned, Some(index));
                    }
                    cleaned.push(byte);
                    index += 1;
                }
            }
        }
    }
    (cleaned, None)
}
