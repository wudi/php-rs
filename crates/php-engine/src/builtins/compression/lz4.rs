//! PECL LZ4 0.8.2: block, raw and frame codecs.

use crate::args::Arguments as CallArgs;
use crate::extension::{
    ConstantDefinition, ConstantValue, ExtensionDefinition, FunctionDefinition,
};
use crate::func::ParamInfo;
use crate::vm::Vm;
use crate::zval::{ZStr, Zval};
use super::super::{arg, has_arg};
use super::common::{FALSE, allow_bytes, long_arg, zs};

const CLEVEL_MAX: i64 = 12;
const CHECKSUM_FRAME: i64 = 1;
const CHECKSUM_BLOCK: i64 = 2;

const CONSTANTS: &[ConstantDefinition] = &[
    ConstantDefinition {
        name: "LZ4_CLEVEL_MIN",
        value: ConstantValue::Integer(2),
    },
    ConstantDefinition {
        name: "LZ4_CLEVEL_MAX",
        value: ConstantValue::Integer(CLEVEL_MAX),
    },
    ConstantDefinition {
        name: "LZ4_VERSION_TEXT",
        value: ConstantValue::Bytes(b"1.9.4"),
    },
    ConstantDefinition {
        name: "LZ4_VERSION_NUMBER",
        value: ConstantValue::Integer(10904),
    },
    ConstantDefinition {
        name: "LZ4_CHECKSUM_FRAME",
        value: ConstantValue::Integer(CHECKSUM_FRAME),
    },
    ConstantDefinition {
        name: "LZ4_CHECKSUM_BLOCK",
        value: ConstantValue::Integer(CHECKSUM_BLOCK),
    },
    ConstantDefinition {
        name: "LZ4_BLOCK_SIZE_64KB",
        value: ConstantValue::Integer(4),
    },
    ConstantDefinition {
        name: "LZ4_BLOCK_SIZE_256KB",
        value: ConstantValue::Integer(5),
    },
    ConstantDefinition {
        name: "LZ4_BLOCK_SIZE_1MB",
        value: ConstantValue::Integer(6),
    },
    ConstantDefinition {
        name: "LZ4_BLOCK_SIZE_4MB",
        value: ConstantValue::Integer(7),
    },
];

static FUNCTIONS: &[FunctionDefinition] = ext_functions! {
    lz4_compress "(string $data, int $level = 0, ?string $extra = null): string|false",
    lz4_uncompress "(string $data, int $maxsize = -1, int $offset = 0): string|false",
    lz4_compress_raw "(string $data, int $level = 0): string|false",
    lz4_uncompress_raw "(string $data, int $maxsize): string|false",
    lz4_compress_frame "(string $data, int $level = 0, int $max_block_size = 0, int $checksums = 0): string|false",
    lz4_uncompress_frame "(string $data): string|false",
};

const INI: &[crate::extension::IniDefinition] = &[crate::extension::IniDefinition {
    name: "lz4.apcu_compression_level",
    default: Some(b"0"),
    access: crate::extension::IniAccess::ALL,
    on_modify: None,
}];

pub(super) const LZ4: ExtensionDefinition = ExtensionDefinition::new("lz4")
    .with_version(|| "0.8.2")
    .with_info(|vm, _| {
        super::common::info_rows(
            vm,
            "lz4",
            &[
                ("Extension version", "0.8.2"),
                ("LZ4 library", "external"),
                ("LZ4 library version", "1.9.4"),
                ("APCu serializer support", "not built"),
            ],
        )
    })
    .with_constants(CONSTANTS)
    .with_ini(INI)
    .with_functions(FUNCTIONS)
    .with_custom_argument_check(lz4_custom_arg)
    .with_process_init(|_| {
        #[cfg(feature = "ext-apcu")]
        super::common::register_apcu_codec("lz4", apcu_encode, apcu_decode);
        Ok(crate::extension::ProcessData::new(|| ()))
    });

fn lz4_custom_arg(param: &ParamInfo) -> bool {
    param.name.as_bytes() == b"data"
}

fn data_string(vm: &mut Vm, args: &CallArgs, fname: &str) -> Option<ZStr> {
    match arg(args, 0) {
        Zval::Str(s) => Some(s),
        _ => {
            vm.warn(format!("{fname} : expects parameter to be string."));
            None
        }
    }
}

fn valid_level(level: i64) -> bool {
    level == 0 || (1..=CLEVEL_MAX).contains(&level)
}

fn compress_into(input: &[u8], level: i64, dst: &mut [u8]) -> Option<usize> {
    let src_len = i32::try_from(input.len()).ok()?;
    if src_len > rs_lz4::MAX_INPUT_SIZE {
        return None;
    }
    let written = if level == 0 {
        rs_lz4::block::compress_default(input, dst)
    } else {
        rs_lz4::hc::compress_hc(input, dst, level as i32)
    };
    (written > 0).then_some(written as usize)
}

fn compress_block(input: &[u8], level: i64) -> Option<Vec<u8>> {
    if !valid_level(level) {
        return None;
    }
    let src_len = i32::try_from(input.len()).ok()?;
    let bound = rs_lz4::compress_bound(src_len);
    if bound <= 0 {
        return None;
    }
    let mut out = vec![0u8; bound as usize];
    let written = compress_into(input, level, &mut out)?;
    out.truncate(written);
    Some(out)
}

/// Compress `input` into one buffer that starts with `header`.
fn compress_prefixed(header: &[u8], input: &[u8], level: i64) -> Option<Vec<u8>> {
    if !valid_level(level) {
        return None;
    }
    let src_len = i32::try_from(input.len()).ok()?;
    let bound = rs_lz4::compress_bound(src_len);
    if bound <= 0 {
        return None;
    }
    let mut out = vec![0u8; header.len() + bound as usize];
    out[..header.len()].copy_from_slice(header);
    let written = compress_into(input, level, &mut out[header.len()..])?;
    out.truncate(header.len() + written);
    Some(out)
}

fn decompress_block(input: &[u8], size: usize) -> Option<Vec<u8>> {
    let mut out = vec![0u8; size];
    let written = rs_lz4::decode::decompress_safe(input, &mut out);
    if written <= 0 {
        return None;
    }
    out.truncate(written as usize);
    Some(out)
}

fn lz4_compress(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(input) = data_string(vm, args, "lz4_compress") else {
        return FALSE;
    };
    let level = long_arg(args, 1, 0);
    if !valid_level(level) {
        vm.warn(format!(
            "lz4_compress: compression level ({level}) must be within 1..{CLEVEL_MAX}"
        ));
        return zs(Vec::new());
    }
    let length = (input.len() as i32).to_ne_bytes();
    let extra = if has_arg(args, 2) {
        match arg(args, 2) {
            Zval::Null | Zval::Undef => ZStr::empty(),
            Zval::Str(s) => s,
            other => ZStr::new(vm.zval_to_bytes_silent(&other)),
        }
    } else {
        ZStr::empty()
    };
    let header = if extra.is_empty() {
        &length[..]
    } else {
        extra.as_bytes()
    };
    match compress_prefixed(header, &input, level) {
        Some(out) => zs(out),
        None => {
            vm.warn("lz4_compress : data error");
            zs(Vec::new())
        }
    }
}

fn lz4_uncompress(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(input) = data_string(vm, args, "lz4_uncompress") else {
        return FALSE;
    };
    let maxsize = long_arg(args, 1, -1);
    let mut offset = long_arg(args, 2, 0);
    let var_len;
    if maxsize > 0 {
        var_len = maxsize;
        if offset == 0 {
            offset = 4;
        }
    } else {
        offset = 4;
        if input.len() < 4 {
            vm.warn("lz4_uncompress : data error");
            return FALSE;
        }
        let mut raw = [0u8; 4];
        raw.copy_from_slice(&input[..4]);
        var_len = i32::from_ne_bytes(raw) as i64;
        if var_len > 0 && (var_len as u64) > (input.len() as u64 - 4).saturating_mul(255) + 64 {
            vm.warn("lz4_uncompress : allocate size error");
            return FALSE;
        }
    }
    if var_len < 0 {
        vm.warn("lz4_uncompress : allocate size error");
        return FALSE;
    }
    let offset = offset.max(0) as usize;
    if offset > input.len() {
        vm.warn("lz4_uncompress : data error");
        return FALSE;
    }
    let size = var_len as usize;
    if !allow_bytes(size) {
        vm.warn("lz4_uncompress : memory error");
        return FALSE;
    }
    match decompress_block(&input[offset..], size) {
        Some(out) if !out.is_empty() => zs(out),
        _ => {
            vm.warn("lz4_uncompress : data error");
            FALSE
        }
    }
}

fn lz4_compress_raw(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(input) = data_string(vm, args, "lz4_compress_raw") else {
        return FALSE;
    };
    let level = long_arg(args, 1, 0);
    if !valid_level(level) {
        vm.warn(format!(
            "lz4_compress_raw: compression level ({level}) must be within 1..{CLEVEL_MAX}"
        ));
        return FALSE;
    }
    match compress_block(&input, level) {
        Some(block) => zs(block),
        None => {
            vm.warn("lz4_compress_raw : compression failed");
            FALSE
        }
    }
}

fn lz4_uncompress_raw(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(input) = data_string(vm, args, "lz4_uncompress_raw") else {
        return FALSE;
    };
    let max_size = long_arg(args, 1, 0);
    if max_size <= 0 {
        vm.warn("lz4_uncompress_raw : max_size parameter is required and must be positive");
        return FALSE;
    }
    if !allow_bytes(max_size as usize) {
        vm.warn("lz4_uncompress_raw : memory error");
        return FALSE;
    }
    match decompress_block(&input, max_size as usize) {
        Some(out) if !out.is_empty() => zs(out),
        _ => {
            vm.warn("lz4_uncompress_raw : decompression failed (corrupted data or wrong max_size)");
            FALSE
        }
    }
}

fn requested_block_id(id: i64) -> i64 {
    if (4..=7).contains(&id) { id } else { 4 }
}

fn block_bytes(id: i64) -> usize {
    match id {
        5 => 256 * 1024,
        6 => 1024 * 1024,
        7 => 4 * 1024 * 1024,
        _ => 64 * 1024,
    }
}

/// `LZ4F_optimalBSID`: shrink the requested block size to the smallest that
/// still holds `src_size`, matching `LZ4F_compressFrame`.
fn optimal_block_id(requested: i64, src_size: usize) -> i64 {
    let requested = requested_block_id(requested);
    let mut proposed = 4;
    while requested > proposed {
        if src_size <= block_bytes(proposed) {
            return proposed;
        }
        proposed += 1;
    }
    requested
}

pub(super) fn compress_frame(
    input: &[u8],
    level: i64,
    max_block_size: i64,
    checksums: i64,
) -> Option<Vec<u8>> {
    let block_id = optimal_block_id(max_block_size, input.len());
    let mut prefs = rs_lz4::frame::Preferences::init();
    prefs.frame_info.block_size_id = block_id as u32;
    // compressFrame marks a single-block payload independent.
    prefs.frame_info.block_mode = if input.len() <= block_bytes(block_id) {
        rs_lz4::frame::BLOCK_INDEPENDENT
    } else {
        rs_lz4::frame::BLOCK_LINKED
    };
    prefs.frame_info.content_checksum_flag = u32::from(checksums & CHECKSUM_FRAME != 0);
    prefs.frame_info.block_checksum_flag = u32::from(checksums & CHECKSUM_BLOCK != 0);
    prefs.frame_info.content_size = input.len() as u64;
    prefs.compression_level = level.max(0) as i32;
    let mut out = vec![0u8; rs_lz4::frame::compress_frame_bound(input.len(), Some(&prefs))];
    let written = rs_lz4::frame::compress_frame(&mut out, input, Some(&prefs)).ok()?;
    out.truncate(written);
    Some(out)
}

pub(super) fn decompress_frame(input: &[u8]) -> Result<Vec<u8>, String> {
    let mut ctx = rs_lz4::frame::Dctx::new(rs_lz4::frame::VERSION);
    let (_, info, _) = ctx.get_frame_info(input);
    if let Err(err) = info {
        return Err(format!("get frame info ({})", err.name()));
    }
    let limit = remaining_frame_limit();
    let out = rs_lz4::frame::decompress_all(input, limit).map_err(|err| err.name().to_string())?;
    if !allow_bytes(out.len()) {
        return Err("memory error".into());
    }
    Ok(out)
}

fn remaining_frame_limit() -> usize {
    super::common::remaining_memory()
}

fn lz4_compress_frame(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(input) = data_string(vm, args, "lz4_compress_frame") else {
        return FALSE;
    };
    match compress_frame(
        &input,
        long_arg(args, 1, 0),
        long_arg(args, 2, 0),
        long_arg(args, 3, 0),
    ) {
        Some(out) => zs(out),
        None => {
            vm.warn("lz4_compress_frame : data error");
            FALSE
        }
    }
}

fn lz4_uncompress_frame(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(input) = data_string(vm, args, "lz4_uncompress_frame") else {
        return FALSE;
    };
    match decompress_frame(&input) {
        Ok(out) => zs(out),
        Err(msg) => {
            vm.warn(format!("lz4_uncompress_frame : {msg}"));
            FALSE
        }
    }
}

#[cfg(feature = "ext-apcu")]
fn apcu_encode(vm: &mut Vm, plain: &[u8]) -> Option<Vec<u8>> {
    let mut level = crate::builtins::ext_kit::ini_int(vm, "lz4.apcu_compression_level");
    if !valid_level(level) {
        level = 0;
    }
    compress_prefixed(&(plain.len() as i32).to_ne_bytes(), plain, level)
}

#[cfg(feature = "ext-apcu")]
fn apcu_decode(bytes: &[u8]) -> Option<Vec<u8>> {
    let (header, block) = bytes.split_first_chunk::<4>()?;
    let size = i32::from_ne_bytes(*header);
    if size < 0 || !allow_bytes(size as usize) {
        return None;
    }
    decompress_block(block, size as usize)
}
