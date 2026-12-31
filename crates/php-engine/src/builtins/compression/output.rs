//! Automatic `zstd.output_compression` / `brotli.output_compression` startup.

use crate::builtins::ext_kit::ini_str;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};

use super::common::accept_encoding;

fn ini_long(vm: &Vm, name: &str) -> i64 {
    ini_str(vm, name)
        .and_then(|s| std::str::from_utf8(s.as_bytes()).ok()?.parse().ok())
        .unwrap_or(0)
}

fn excluded(vm: &Vm, codec: &str) -> bool {
    let Some(ctype) = vm.mimetype.as_ref() else {
        return false;
    };
    let ctype = ctype.as_bytes();
    let extra = ini_str(vm, &format!("{codec}.output_compression_exclude_types"))
        .map(|s| s.to_vec())
        .unwrap_or_default();
    let builtin = match codec {
        #[cfg(feature = "ext-zstd")]
        "zstd" => super::zstd::MIME_EXCLUDE,
        #[cfg(feature = "ext-brotli")]
        _ => super::brotli::MIME_EXCLUDE,
        #[cfg(not(feature = "ext-brotli"))]
        _ => "",
    };
    let hay = format!("{}, {}", builtin, String::from_utf8_lossy(&extra));
    let ctype = String::from_utf8_lossy(ctype).to_ascii_lowercase();
    hay.split(',').any(|item| {
        let item = item.trim().to_ascii_lowercase();
        if item.is_empty() {
            return false;
        }
        if let Some(prefix) = item.strip_suffix("/*") {
            ctype.starts_with(prefix) && ctype.as_bytes().get(prefix.len()) == Some(&b'/')
        } else {
            ctype == item || ctype.starts_with(&format!("{item};"))
        }
    })
}

fn start_one(vm: &mut Vm, codec: &str, token: &[u8], handler: &str) {
    let level = ini_long(vm, &format!("{codec}.output_compression"));
    if level == 0 {
        return;
    }
    if !accept_encoding(vm, token) {
        return;
    }
    if excluded(vm, codec) {
        return;
    }
    let size = if level == 1 {
        4096
    } else {
        level.max(0) as usize
    };
    vm.ob_start(
        Some(Zval::Str(ZStr::from(handler))),
        size,
        112,
        ZStr::from(handler),
    );
}

pub(crate) fn request_start(vm: &mut Vm) {
    if vm.sapi_name == "cli" {
        return;
    }
    #[cfg(feature = "ext-zstd")]
    start_one(vm, "zstd", b"zstd", "ob_zstd_handler");
    #[cfg(feature = "ext-brotli")]
    start_one(vm, "brotli", b"br", "ob_brotli_handler");
}
