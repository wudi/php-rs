//! Experimental fast path for the pinned Composer classmap scanner.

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
    let entry = b"public function clean(): string\n{";
    let offset = memchr::memmem::find(source, entry)? + entry.len();
    let branch = concat!(
        " if ($this->rawContents && $this->index === 0 && $this->maxMatches > 1",
        " && \\function_exists('php_rs_composer_clean_source')) {",
        " $native = \\php_rs_composer_clean_source($this->contents);",
        " if (\\is_string($native)) { $this->index = $this->len; return $native; } }",
    );
    let mut patched = Vec::with_capacity(source.len() + branch.len());
    patched.extend_from_slice(&source[..offset]);
    patched.extend_from_slice(branch.as_bytes());
    patched.extend_from_slice(&source[offset..]);
    Some(patched)
}

pub(super) fn clean_composer_source(_vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(Zval::Str(source)) = args.first() else {
        return Zval::Null;
    };
    // The upstream scanner handles heredocs and its one-match shortcut.
    if memchr::memmem::find(source, b"<<<").is_some() {
        return Zval::Null;
    }
    Zval::Str(ZStr::new(clean(source)))
}

fn clean(source: &[u8]) -> Vec<u8> {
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
                    cleaned.push(byte);
                    index += 1;
                }
            }
        }
    }
    cleaned
}
