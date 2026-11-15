//! Expand repository metadata using the pinned Composer minifier's delta format.

use std::rc::Rc;

use sha2::{Digest, Sha256};

use crate::array::{Key, ZArray};
use crate::builtins::pcre::PHP_PCRE_NO_ERROR;
use crate::vm::Vm;
use crate::zval::Zval;

use super::schema::ordinary_pcre_limits;

pub(super) fn patch_repository_stability(
    vm: &Vm,
    filename: &[u8],
    source: &[u8],
) -> Option<Vec<u8>> {
    const SOURCE_DIGEST: [u8; 32] = [
        0x27, 0x78, 0x70, 0x07, 0xc6, 0x87, 0xc3, 0x40, 0xd5, 0x90, 0x41, 0xfc, 0xdd, 0xaa, 0x26,
        0xb4, 0x0a, 0x18, 0x68, 0x72, 0x4e, 0x22, 0xcb, 0xc8, 0xd2, 0x2c, 0x4d, 0x01, 0xce, 0x0c,
        0x57, 0xa1,
    ];
    if !filename.starts_with(b"phar://")
        || !filename.ends_with(b"/Composer/Repository/ComposerRepository.php")
        || !vm
            .builtin_fns
            .contains_key(b"php_rs_composer_numeric_version_allowed".as_slice())
        || Sha256::digest(source).as_slice() != SOURCE_DIGEST
    {
        return None;
    }
    let target = b"!StabilityFilter::isPackageAcceptable($acceptableStabilities, $stabilityFlags, [$name], VersionParser::parseStability($version))";
    let offset = memchr::memmem::find(source, target)?;
    let branch = concat!(
        r"!((\function_exists('php_rs_composer_numeric_version_allowed')",
        r" ? \php_rs_composer_numeric_version_allowed($version, $name, $acceptableStabilities, $stabilityFlags) : null)",
        r" ?? StabilityFilter::isPackageAcceptable($acceptableStabilities, $stabilityFlags, [$name], VersionParser::parseStability($version)))",
    );
    let mut patched = Vec::with_capacity(source.len() + branch.len() - target.len());
    patched.extend_from_slice(&source[..offset]);
    patched.extend_from_slice(branch.as_bytes());
    patched.extend_from_slice(&source[offset + target.len()..]);
    Some(patched)
}

pub(in crate::builtins) fn numeric_version_allowed(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let [
        _,
        Zval::Str(name),
        Zval::Arr(acceptable),
        Zval::Arr(flags),
        ..,
    ] = args
    else {
        return Zval::Null;
    };
    let allowed = match flags.get(&Key::from_zstr(name)).map(Zval::deref) {
        None | Some(Zval::Null) => acceptable
            .get_str(b"stable")
            .is_some_and(|value| !matches!(value.deref(), Zval::Null)),
        Some(Zval::Long(flag)) => flag >= 0,
        _ => return Zval::Null,
    };
    // The first call still lets Composer autoload the filter. Its normal
    // implementation compares stable versions using a stability value of 0.
    let Some(archive) = vm
        .classes
        .get(b"composer\\package\\version\\stabilityfilter".as_slice())
        .and_then(|entry| entry.filename.as_ref())
        .and_then(|path| path.strip_suffix(b"/src/Composer/Package/Version/StabilityFilter.php"))
        .filter(|archive| archive.starts_with(b"phar://"))
    else {
        return Zval::Null;
    };
    let parser = vm
        .classes
        .get(b"composer\\package\\version\\versionparser".as_slice());
    if !parser.is_some_and(|entry| {
        entry
            .filename
            .as_ref()
            .and_then(|path| path.strip_suffix(b"/src/Composer/Package/Version/VersionParser.php"))
            == Some(archive)
            && entry
                .parent
                .as_ref()
                .and_then(|parent| parent.filename.as_ref())
                .is_some_and(|path| {
                    path.starts_with(b"phar://")
                        && path.ends_with(b"/composer/semver/src/VersionParser.php")
                })
    }) || !matches!(is_stable_numeric_version(vm, args), Zval::Bool(true))
    {
        return Zval::Null;
    }
    Zval::Bool(allowed)
}

pub(super) fn patch_branch_alias(vm: &Vm, filename: &[u8], source: &[u8]) -> Option<Vec<u8>> {
    const SOURCE_DIGEST: [u8; 32] = [
        0xd9, 0x80, 0x34, 0xbc, 0x0d, 0xce, 0x16, 0x84, 0x2e, 0x87, 0x7d, 0xf4, 0x33, 0xe9, 0xdf,
        0x3e, 0xa3, 0x7b, 0xf8, 0xbf, 0xd7, 0x6e, 0x86, 0xf2, 0x73, 0x70, 0xc6, 0x8a, 0xf8, 0x23,
        0x07, 0x70,
    ];
    if !filename.starts_with(b"phar://")
        || !filename.ends_with(b"/Composer/Package/Loader/ArrayLoader.php")
        || !vm
            .builtin_fns
            .contains_key(b"php_rs_composer_has_no_branch_alias".as_slice())
        || Sha256::digest(source).as_slice() != SOURCE_DIGEST
    {
        return None;
    }
    let entry = b"public function getBranchAlias(array $config): ?string\n{";
    let offset = memchr::memmem::find(source, entry)? + entry.len();
    let branch = concat!(
        r" if (\function_exists('php_rs_composer_has_no_branch_alias')",
        r" && \php_rs_composer_has_no_branch_alias($config)) { return null; }",
    );
    let mut patched = Vec::with_capacity(source.len() + branch.len());
    patched.extend_from_slice(&source[..offset]);
    patched.extend_from_slice(branch.as_bytes());
    patched.extend_from_slice(&source[offset..]);
    Some(patched)
}

pub(in crate::builtins) fn has_no_branch_alias(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(Zval::Arr(config)) = args.first() else {
        return Zval::Bool(false);
    };
    let Some(Zval::Str(version)) = config.get_str(b"version") else {
        return Zval::Bool(false);
    };
    let version = version.as_bytes();
    // Non-string versions and development branches retain the loader's
    // coercion, validation, and alias handling.
    Zval::Bool(
        !version.starts_with(b"dev-")
            && !version.ends_with(b"-dev")
            && [
                (
                    b"is_scalar".as_slice(),
                    b"composer\\package\\loader\\is_scalar".as_slice(),
                ),
                (b"is_string", b"composer\\package\\loader\\is_string"),
                (b"strpos", b"composer\\package\\loader\\strpos"),
                (b"substr", b"composer\\package\\loader\\substr"),
            ]
            .into_iter()
            .all(|(builtin, namespaced)| {
                vm.builtin_fns.contains_key(builtin) && !vm.functions.contains_key(namespaced)
            }),
    )
}

pub(super) fn patch_stability(vm: &Vm, filename: &[u8], source: &[u8]) -> Option<Vec<u8>> {
    const SOURCE_DIGEST: [u8; 32] = [
        0x4f, 0x43, 0x6e, 0xf8, 0xc6, 0x7d, 0x92, 0xb7, 0x29, 0x4f, 0x3e, 0x32, 0xb0, 0x10, 0xb3,
        0x81, 0x41, 0x82, 0x45, 0x0d, 0x0a, 0x53, 0x2e, 0xe4, 0x71, 0x7e, 0x9d, 0x8e, 0x74, 0x85,
        0x32, 0x1a,
    ];
    if !filename.starts_with(b"phar://")
        || !filename.ends_with(b"/semver/src/VersionParser.php")
        || !vm
            .builtin_fns
            .contains_key(b"php_rs_composer_is_stable_numeric_version".as_slice())
        || Sha256::digest(source).as_slice() != SOURCE_DIGEST
    {
        return None;
    }
    let entry = b"public static function parseStability($version)\n{";
    let offset = memchr::memmem::find(source, entry)? + entry.len();
    let branch = concat!(
        r" if (\function_exists('php_rs_composer_is_stable_numeric_version')",
        r" && \php_rs_composer_is_stable_numeric_version($version)) { return 'stable'; }",
    );
    let mut patched = Vec::with_capacity(source.len() + branch.len());
    patched.extend_from_slice(&source[..offset]);
    patched.extend_from_slice(branch.as_bytes());
    patched.extend_from_slice(&source[offset..]);
    Some(patched)
}

pub(in crate::builtins) fn is_stable_numeric_version(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let Some(Zval::Str(version)) = args.first() else {
        return Zval::Bool(false);
    };
    let bytes = version.as_bytes();
    if bytes.len() > 255
        || !bytes
            .split(|byte| *byte == b'.')
            .all(|component| !component.is_empty() && component.iter().all(u8::is_ascii_digit))
        || !ordinary_pcre_limits(vm)
        || !vm.builtin_fns.contains_key(b"preg_replace".as_slice())
        || !vm.builtin_fns.contains_key(b"strtolower".as_slice())
        || !vm.builtin_fns.contains_key(b"strpos".as_slice())
        || !vm.builtin_fns.contains_key(b"substr".as_slice())
        || [
            b"composer\\semver\\preg_replace".as_slice(),
            b"composer\\semver\\preg_match",
            b"composer\\semver\\strtolower",
            b"composer\\semver\\strpos",
            b"composer\\semver\\substr",
        ]
        .into_iter()
        .any(|name| vm.functions.contains_key(name))
    {
        return Zval::Bool(false);
    }
    // The original hash stripping and stability matching both succeed.
    vm.ext.preg_last_error = PHP_PCRE_NO_ERROR;
    Zval::Bool(true)
}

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
