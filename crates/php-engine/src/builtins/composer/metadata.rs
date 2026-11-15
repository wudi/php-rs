//! Expand repository metadata using the pinned Composer minifier's delta format.

use std::rc::Rc;

use sha2::{Digest, Sha256};

use crate::array::ZArray;
use crate::vm::Vm;
use crate::zval::Zval;

pub(super) fn patch_expander(vm: &Vm, filename: &[u8], source: &[u8]) -> Option<Vec<u8>> {
    const SOURCE_DIGEST: [u8; 32] = [
        0x3c, 0x16, 0xd4, 0x2a, 0x41, 0x71, 0x8c, 0x55, 0xa6, 0xf8, 0x3d, 0xc7, 0x7f, 0x07, 0xa6,
        0x01, 0x04, 0x1f, 0x1e, 0x27, 0xec, 0xbf, 0x63, 0xb3, 0x4c, 0x3e, 0xb0, 0xea, 0xa1, 0xd8,
        0x3e, 0x0e,
    ];
    if !filename.starts_with(b"phar://")
        || !filename.ends_with(b"/metadata-minifier/src/MetadataMinifier.php")
        || !vm
            .builtin_fns
            .contains_key(b"php_rs_composer_expand_metadata".as_slice())
        || Sha256::digest(source).as_slice() != SOURCE_DIGEST
    {
        return None;
    }
    let entry = b"public static function expand(array $versions)\n{";
    let offset = memchr::memmem::find(source, entry)? + entry.len();
    let branch = concat!(
        r" if (\function_exists('php_rs_composer_expand_metadata')) {",
        r" $expanded = \php_rs_composer_expand_metadata($versions);",
        r" if ($expanded !== null) { return $expanded; } }",
    );
    let mut patched = Vec::with_capacity(source.len() + branch.len());
    patched.extend_from_slice(&source[..offset]);
    patched.extend_from_slice(branch.as_bytes());
    patched.extend_from_slice(&source[offset..]);
    Some(patched)
}

pub(in crate::builtins) fn expand_metadata(_vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(Zval::Arr(versions)) = args.first() else {
        return Zval::Null;
    };
    let mut result = ZArray::with_capacity(versions.len());
    let mut expanded = Rc::new(ZArray::with_capacity(0));
    for (_, row) in versions.iter() {
        let Zval::Arr(delta) = row else {
            return Zval::Null;
        };
        if expanded.is_empty() {
            if delta.iter().any(|(_, value)| value.is_ref()) {
                return Zval::Null;
            }
            // An empty expansion starts a new full row, including literal
            // "__unset" values, exactly as in the original decoder.
            expanded = delta.clone();
        } else if !delta.is_empty() {
            let current = Rc::make_mut(&mut expanded);
            for (key, value) in delta.iter() {
                match value {
                    Zval::Ref(_) => return Zval::Null,
                    Zval::Str(marker) if marker.as_bytes() == b"__unset" => {
                        current.remove(key);
                    }
                    _ => {
                        current.set(key.clone(), value.clone());
                    }
                }
            }
        }
        result.push(Zval::Arr(expanded.clone()));
    }
    Zval::Arr(Rc::new(result))
}
