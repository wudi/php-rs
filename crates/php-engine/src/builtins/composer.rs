//! Experimental fast path for the pinned Composer classmap scanner.

use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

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
