//! PECL zstd 0.20.0: one-shot, dictionary and incremental codecs.

use crate::args::Arguments as CallArgs;
use crate::builtins::BuiltinClass;
use crate::extension::{
    ClassDefinition, ConstantDefinition, ConstantValue, ExtensionDefinition, FunctionDefinition,
    IniAccess, IniDefinition,
};
use crate::object::{Extra, NativeData};
use crate::vm::Vm;
use crate::zval::Zval;
use std::cell::RefCell;
use std::io;
use zstd::stream::raw::{Decoder, Encoder, InBuffer, Operation, OutBuffer};

use super::common::{
    FALSE, accept_encoding, allow_bytes, bool_arg, context_object, grow_to, long_arg, obj_of_class,
    opt_string_arg, string_arg, zs,
};

pub(super) const MIME_EXCLUDE: &str = "video/*, audio/*, image/png, image/gif, image/jpeg, image/jxl, image/jp2, image/jpm, image/webp, image/avif, image/x-icon, image/vnd.microsoft.icon, font/woff, application/font-woff, application/x-font-woff, font/woff2, application/pdf, application/x-pdf, application/zip, application/x-zip, application/zip-compressed, application/x-zip-compressed, application/7z-compressed, application/x-7z-compressed, application/vnd.rar, application/x-vnd.rar, application/gzip, application/x-gzip, application/zstd, application/x-zstd, application/br, application/x-br, application/lz4, application/x-lz4, application/bzip2, application/x-bzip2";
const LEVEL_DEFAULT: i64 = 3;
const OUT_CHUNK: usize = 128 * 1024;

const CONSTANTS: &[ConstantDefinition] = &[
    ConstantDefinition {
        name: "ZSTD_COMPRESS_LEVEL_MIN",
        value: ConstantValue::Integer(1),
    },
    ConstantDefinition {
        name: "ZSTD_COMPRESS_LEVEL_MAX",
        value: ConstantValue::Integer(22),
    },
    ConstantDefinition {
        name: "ZSTD_COMPRESS_LEVEL_DEFAULT",
        value: ConstantValue::Integer(LEVEL_DEFAULT),
    },
    ConstantDefinition {
        name: "ZSTD_VERSION_NUMBER",
        value: ConstantValue::Integer(10600),
    },
    ConstantDefinition {
        name: "ZSTD_VERSION_TEXT",
        value: ConstantValue::Bytes(b"1.6.0"),
    },
];

const INI: &[IniDefinition] = &[
    IniDefinition {
        name: "zstd.output_compression",
        default: Some(b"0"),
        access: IniAccess::ALL,
        on_modify: None,
    },
    IniDefinition {
        name: "zstd.output_compression_level",
        default: Some(b"3"),
        access: IniAccess::ALL,
        on_modify: None,
    },
    IniDefinition {
        name: "zstd.output_compression_exclude_types",
        default: Some(b""),
        access: IniAccess::ALL,
        on_modify: None,
    },
    IniDefinition {
        name: "zstd.output_compression_dict",
        default: Some(b""),
        access: IniAccess::ALL,
        on_modify: None,
    },
    IniDefinition {
        name: "zstd.apcu_compression_level",
        default: Some(b"3"),
        access: IniAccess::ALL,
        on_modify: None,
    },
];

static FUNCTIONS: &[FunctionDefinition] = ext_functions! {
    zstd_compress "(string $data, int $level = ZSTD_COMPRESS_LEVEL_DEFAULT, ?string $dict = null): string|false",
    zstd_uncompress "(string $data, ?string $dict = null): string|false",
    zstd_decompress "(string $data, ?string $dict = null): string|false" => zstd_uncompress,
    zstd_compress_dict "(string $data, string $dict, int $level = ZSTD_COMPRESS_LEVEL_DEFAULT): string|false",
    zstd_uncompress_dict "(string $data, string $dict): string|false",
    zstd_compress_usingcdict "(string $data, string $dict, int $level = ZSTD_COMPRESS_LEVEL_DEFAULT): string|false" => zstd_compress_dict,
    zstd_decompress_dict "(string $data, string $dict): string|false" => zstd_uncompress_dict,
    zstd_uncompress_usingcdict "(string $data, string $dict): string|false" => zstd_uncompress_dict,
    zstd_decompress_usingcdict "(string $data, string $dict): string|false" => zstd_uncompress_dict,
    zstd_compress_init "(int $level = ZSTD_COMPRESS_LEVEL_DEFAULT, ?string $dict = null): Zstd\\Compress\\Context|false",
    zstd_compress_add "(Zstd\\Compress\\Context $context, string $data, bool $end = false): string|false",
    zstd_uncompress_init "(?string $dict = null): Zstd\\UnCompress\\Context|false",
    zstd_uncompress_add "(Zstd\\UnCompress\\Context $context, string $data): string|false",
    Zstd::compress "(string $data, int $level = \\ZSTD_COMPRESS_LEVEL_DEFAULT, ?string $dict = null): string|false" => zstd_compress,
    Zstd::uncompress "(string $data, ?string $dict = null): string|false" => zstd_uncompress,
    Zstd::decompress "(string $data, ?string $dict = null): string|false" => zstd_uncompress,
    Zstd::compress_dict "(string $data, string $dict, int $level = \\ZSTD_COMPRESS_LEVEL_DEFAULT): string|false" => zstd_compress_dict,
    Zstd::compress_usingcdict "(string $data, string $dict, int $level = \\ZSTD_COMPRESS_LEVEL_DEFAULT): string|false" => zstd_compress_dict,
    Zstd::uncompress_dict "(string $data, string $dict): string|false" => zstd_uncompress_dict,
    Zstd::decompress_dict "(string $data, string $dict): string|false" => zstd_uncompress_dict,
    Zstd::uncompress_usingcdict "(string $data, string $dict): string|false" => zstd_uncompress_dict,
    Zstd::decompress_usingcdict "(string $data, string $dict): string|false" => zstd_uncompress_dict,
    Zstd::compress_init "(int $level = \\ZSTD_COMPRESS_LEVEL_DEFAULT, ?string $dict = null): \\Zstd\\Compress\\Context|false" => zstd_compress_init,
    Zstd::compress_add "(\\Zstd\\Compress\\Context $context, string $data, bool $end = false): string|false" => zstd_compress_add,
    Zstd::uncompress_init "(?string $dict = null): \\Zstd\\UnCompress\\Context|false" => zstd_uncompress_init,
    Zstd::uncompress_add "(\\Zstd\\UnCompress\\Context $context, string $data): string|false" => zstd_uncompress_add,
    ob_zstd_handler "(string $data, int $flags): string|false",
};

static COMPRESS_HANDLERS: BuiltinClass = BuiltinClass {
    no_new: true,
    no_clone: true,
    ctor_error: Some(
        "Cannot directly construct Zstd\\Compress\\Context, use zstd_compress_init() instead",
    ),
    create: Some(create_compress_ctx),
    ..BuiltinClass::new("zstd\\compress\\context", &[])
};

static UNCOMPRESS_HANDLERS: BuiltinClass = BuiltinClass {
    no_new: true,
    no_clone: true,
    ctor_error: Some(
        "Cannot directly construct Zstd\\UnCompress\\Context, use zstd_uncompress_init() instead",
    ),
    create: Some(create_uncompress_ctx),
    ..BuiltinClass::new("zstd\\uncompress\\context", &[])
};

static CLASSES: &[ClassDefinition] = &[
    ClassDefinition {
        name: "Zstd\\Compress\\Context",
        declaration: "namespace Zstd\\Compress; /** @not-serializable */ final class Context {}",
        handlers: &COMPRESS_HANDLERS,
        clone: None,
    },
    ClassDefinition {
        name: "Zstd\\UnCompress\\Context",
        declaration: "namespace Zstd\\UnCompress; /** @not-serializable */ final class Context {}",
        handlers: &UNCOMPRESS_HANDLERS,
        clone: None,
    },
];

pub(super) const ZSTD: ExtensionDefinition = ExtensionDefinition::new("zstd")
    .with_version(|| "0.20.0")
    .with_info(|vm, _| {
        super::common::info_rows(vm, "zstd", &[
            ("Extension version", "0.20.0"),
            ("Zstd library", "bundled"),
            ("Zstd interface version", "1.5.6"),
            ("APCu serializer support", "not built"),
            (
                "Built-in output compression exclusions",
                "video/*, audio/*, image/png, image/gif, image/jpeg, image/jxl, image/jp2, image/jpm, image/webp, image/avif, image/x-icon, image/vnd.microsoft.icon, font/woff, application/font-woff, application/x-font-woff, font/woff2, application/pdf, application/x-pdf, application/zip, application/x-zip, application/zip-compressed, application/x-zip-compressed, application/7z-compressed, application/x-7z-compressed, application/vnd.rar, application/x-vnd.rar, application/gzip, application/x-gzip, application/zstd, application/x-zstd, application/br, application/x-br, application/lz4, application/x-lz4, application/bzip2, application/x-bzip2",
            ),
        ])
    })
    .with_constants(CONSTANTS)
    .with_ini(INI)
    .with_functions(FUNCTIONS)
    .with_classes(CLASSES)
    .with_process_init(|_| {
        #[cfg(feature = "ext-apcu")]
        super::common::register_apcu_codec("zstd", apcu_encode, apcu_decode);
        Ok(crate::extension::ProcessData::new(|| ()))
    });

struct CompressCtx {
    encoder: Option<Encoder<'static>>,
}

struct UncompressCtx {
    decoder: Option<Decoder<'static>>,
}

impl NativeData for RefCell<CompressCtx> {
    fn trace(&self, _visit: &mut dyn FnMut(&Zval)) {}
}

impl NativeData for RefCell<UncompressCtx> {
    fn trace(&self, _visit: &mut dyn FnMut(&Zval)) {}
}

fn create_compress_ctx(_vm: &mut Vm, _ce: &std::rc::Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(RefCell::new(CompressCtx { encoder: None })))
}

fn create_uncompress_ctx(_vm: &mut Vm, _ce: &std::rc::Rc<crate::class::ClassEntry>) -> Extra {
    Extra::Native(Box::new(RefCell::new(UncompressCtx { decoder: None })))
}

fn max_level() -> i64 {
    i64::from(zstd::zstd_safe::max_c_level())
}

fn check_level(vm: &mut Vm, level: i64) -> bool {
    if level > max_level() {
        let name = vm.current_function_name();
        vm.docref_warning(
            &name,
            format!(
                "compression level ({level}) must be within 1..{} or smaller then 0",
                max_level()
            )
            .as_bytes(),
        );
        false
    } else {
        true
    }
}

fn dict_bytes(dict: &Option<crate::zval::ZStr>) -> Option<&[u8]> {
    dict.as_ref().map(|s| s.as_bytes())
}

pub(super) fn compress_bytes(input: &[u8], level: i64, dict: Option<&[u8]>) -> io::Result<Vec<u8>> {
    match dict {
        Some(dict) => {
            let mut ctx = zstd::zstd_safe::CCtx::create();
            let mut out = vec![0u8; zstd::zstd_safe::compress_bound(input.len())];
            let written = ctx
                .compress_using_dict(&mut out, input, dict, level as i32)
                .map_err(|code| io::Error::other(zstd::zstd_safe::get_error_name(code)))?;
            out.truncate(written);
            Ok(out)
        }
        None => zstd::bulk::compress(input, level as i32),
    }
}

pub(super) fn uncompress_bytes(input: &[u8], dict: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let declared = match zstd::zstd_safe::get_frame_content_size(input) {
        Err(_) => return Err("it was not compressed by zstd".into()),
        Ok(size) => size,
    };
    // A finished frame can be sliced so trailing frames are ignored. A flushed
    // unfinished frame has no compressed size yet; decode whatever is present.
    let finished_len = zstd::zstd_safe::find_frame_compressed_size(input).ok();
    let input = match finished_len {
        Some(frame_len) => input
            .get(..frame_len)
            .ok_or_else(|| "incomplete frame".to_string())?,
        None => input,
    };
    // Decode a complete frame of known size straight into its output. Any
    // unusual frame falls through to the streaming path, which owns errors.
    if dict.is_none()
        && finished_len.is_some()
        && input.starts_with(&[0x28, 0xb5, 0x2f, 0xfd])
        && let Some(size) = declared.and_then(|size| usize::try_from(size).ok())
        && size > 0
        && size <= input.len().saturating_mul(32768)
        && size <= super::common::remaining_memory()
        && allow_bytes(size)
        && let Ok(out) = zstd::bulk::decompress(input, size)
        && out.len() == size
    {
        return Ok(out);
    }
    let mut decoder = match dict {
        Some(dict) => Decoder::with_dictionary(dict).map_err(|e| e.to_string())?,
        None => Decoder::new().map_err(|e| e.to_string())?,
    };
    let mut input_buf = InBuffer::around(input);
    let mut out = Vec::new();
    let mut chunk = vec![0u8; OUT_CHUNK];
    let mut frame_done = false;
    loop {
        if !grow_to(&mut chunk, OUT_CHUNK) {
            return Err("uncompressed data is too large".into());
        }
        let mut output = OutBuffer::around(&mut chunk);
        let remaining = decoder
            .run(&mut input_buf, &mut output)
            .map_err(|e| e.to_string())?;
        let written = output.pos();
        if written > 0 {
            if !allow_bytes(out.len() + written) {
                return Err("uncompressed data is too large".into());
            }
            out.extend_from_slice(&chunk[..written]);
        }
        // PHP stops after the first complete frame and ignores trailing bytes.
        if remaining == 0 {
            frame_done = true;
        }
        if frame_done {
            if written < OUT_CHUNK {
                break;
            }
            continue;
        }
        if written == 0 && input_buf.pos() == input.len() {
            break;
        }
        if input_buf.pos() == input.len() && written < OUT_CHUNK {
            break;
        }
    }
    if finished_len.is_some() && !frame_done {
        return Err("incomplete frame".into());
    }
    if finished_len.is_some()
        && let Some(size) = declared
        && size != out.len() as u64
    {
        return Err("decompressed size does not match frame content size".into());
    }
    Ok(out)
}

fn zstd_compress(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(input) = string_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let level = long_arg(args, 1, LEVEL_DEFAULT);
    if !check_level(vm, level) {
        return FALSE;
    }
    let Some(dict) = opt_string_arg(vm, args, 2) else {
        return Zval::Null;
    };
    match compress_bytes(input.as_bytes(), level, dict_bytes(&dict)) {
        Ok(out) => zs(out),
        Err(err) => {
            let name = vm.current_function_name();
            vm.docref_warning(&name, err.to_string().as_bytes());
            FALSE
        }
    }
}

fn zstd_uncompress(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(input) = string_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(dict) = opt_string_arg(vm, args, 1) else {
        return Zval::Null;
    };
    match uncompress_bytes(input.as_bytes(), dict_bytes(&dict)) {
        Ok(out) => zs(out),
        Err(msg) => {
            let name = vm.current_function_name();
            vm.docref_warning(&name, msg.as_bytes());
            FALSE
        }
    }
}

fn zstd_compress_dict(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(input) = string_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(dict) = string_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let level = long_arg(args, 2, LEVEL_DEFAULT);
    if !check_level(vm, level) {
        return FALSE;
    }
    match compress_bytes(input.as_bytes(), level, Some(dict.as_bytes())) {
        Ok(out) => zs(out),
        Err(err) => {
            let name = vm.current_function_name();
            vm.docref_warning(&name, err.to_string().as_bytes());
            FALSE
        }
    }
}

fn zstd_uncompress_dict(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(input) = string_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(dict) = string_arg(vm, args, 1) else {
        return Zval::Null;
    };
    match uncompress_bytes(input.as_bytes(), Some(dict.as_bytes())) {
        Ok(out) => zs(out),
        Err(msg) => {
            let name = vm.current_function_name();
            vm.docref_warning(&name, msg.as_bytes());
            FALSE
        }
    }
}

fn zstd_compress_init(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let level = long_arg(args, 0, LEVEL_DEFAULT);
    if !check_level(vm, level) {
        return FALSE;
    }
    let Some(dict) = opt_string_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let encoder = match dict_bytes(&dict) {
        Some(dict) => Encoder::with_dictionary(level as i32, dict),
        None => Encoder::new(level as i32),
    };
    let Ok(encoder) = encoder else {
        let name = vm.current_function_name();
        vm.docref_warning(&name, b"failed to create compress context");
        return FALSE;
    };
    let Some(obj) = context_object(vm, b"zstd\\compress\\context") else {
        return FALSE;
    };
    obj.native::<RefCell<CompressCtx>, _>(|c| c.borrow_mut().encoder = Some(encoder));
    Zval::Obj(obj)
}

fn drain_encoder(encoder: &mut Encoder<'static>, input: &[u8], end: bool) -> io::Result<Vec<u8>> {
    let mut in_buf = InBuffer::around(input);
    let mut out = Vec::new();
    let mut chunk = vec![0u8; 16 * 1024];
    loop {
        let mut output = OutBuffer::around(&mut chunk);
        let remaining = if end {
            encoder.run(&mut in_buf, &mut output)?;
            encoder.finish(&mut output, false)?
        } else {
            encoder.run(&mut in_buf, &mut output)?;
            encoder.flush(&mut output)?
        };
        let written = output.pos();
        out.extend_from_slice(&chunk[..written]);
        if in_buf.pos() == input.len() && remaining == 0 {
            break;
        }
    }
    Ok(out)
}

fn zstd_compress_add(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = obj_of_class(vm, args, 0, "Zstd\\Compress\\Context") else {
        return Zval::Null;
    };
    let Some(input) = string_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let end = bool_arg(args, 2, false);
    let result = obj.native::<RefCell<CompressCtx>, _>(|c| {
        let mut ctx = c.borrow_mut();
        let Some(encoder) = ctx.encoder.as_mut() else {
            return Err("failed to prepare incremental compress".to_string());
        };
        drain_encoder(encoder, input.as_bytes(), end).map_err(|e| e.to_string())
    });
    match result {
        Some(Ok(out)) => zs(out),
        Some(Err(msg)) => {
            let name = vm.current_function_name();
            vm.docref_warning(&name, msg.as_bytes());
            FALSE
        }
        None => {
            let name = vm.current_function_name();
            vm.docref_warning(&name, b"failed to prepare incremental compress");
            FALSE
        }
    }
}

fn zstd_uncompress_init(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(dict) = opt_string_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let decoder = match dict_bytes(&dict) {
        Some(dict) => Decoder::with_dictionary(dict),
        None => Decoder::new(),
    };
    let Ok(decoder) = decoder else {
        let name = vm.current_function_name();
        vm.docref_warning(&name, b"failed to prepare uncompression");
        return FALSE;
    };
    let Some(obj) = context_object(vm, b"zstd\\uncompress\\context") else {
        return FALSE;
    };
    obj.native::<RefCell<UncompressCtx>, _>(|c| c.borrow_mut().decoder = Some(decoder));
    Zval::Obj(obj)
}

fn drain_decoder(decoder: &mut Decoder<'static>, input: &[u8]) -> Result<Vec<u8>, String> {
    let mut in_buf = InBuffer::around(input);
    let mut out = Vec::new();
    let mut reserve = OUT_CHUNK;
    loop {
        let mut chunk = vec![0u8; reserve];
        let mut output = OutBuffer::around(&mut chunk);
        decoder
            .run(&mut in_buf, &mut output)
            .map_err(|e| e.to_string())?;
        let written = output.pos();
        if written > 0 {
            if !allow_bytes(out.len() + written) {
                return Err("uncompressed data is too large".into());
            }
            out.extend_from_slice(&chunk[..written]);
        }
        if in_buf.pos() == input.len() && written < reserve {
            break;
        }
        if written == reserve && reserve < 4 * OUT_CHUNK {
            reserve += OUT_CHUNK;
        }
        if in_buf.pos() == input.len() && written == 0 {
            break;
        }
    }
    Ok(out)
}

fn zstd_uncompress_add(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = obj_of_class(vm, args, 0, "Zstd\\UnCompress\\Context") else {
        return Zval::Null;
    };
    let Some(input) = string_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let result = obj.native::<RefCell<UncompressCtx>, _>(|c| {
        let mut ctx = c.borrow_mut();
        let Some(decoder) = ctx.decoder.as_mut() else {
            return Err("failed to prepare incremental uncompress".to_string());
        };
        drain_decoder(decoder, input.as_bytes())
    });
    match result {
        Some(Ok(out)) => zs(out),
        Some(Err(msg)) => {
            let name = vm.current_function_name();
            vm.docref_warning(&name, msg.as_bytes());
            FALSE
        }
        None => {
            let name = vm.current_function_name();
            vm.docref_warning(&name, b"failed to prepare incremental uncompress");
            FALSE
        }
    }
}

fn ob_zstd_handler(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(data) = string_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let flags = long_arg(args, 1, 0);
    if !accept_encoding(vm, b"zstd") {
        return FALSE;
    }
    if flags & crate::vm::output::OB_START != 0 {
        vm.header_op(b"Content-Encoding: zstd");
        vm.header_op(b"Vary: Accept-Encoding");
    }
    match compress_bytes(data.as_bytes(), LEVEL_DEFAULT, None) {
        Ok(out) => zs(out),
        Err(_) => FALSE,
    }
}

#[cfg(feature = "ext-apcu")]
fn apcu_encode(vm: &mut Vm, plain: &[u8]) -> Option<Vec<u8>> {
    let level = crate::builtins::ext_kit::ini_int(vm, "zstd.apcu_compression_level");
    let level = if level == 0 || level > max_level() {
        LEVEL_DEFAULT
    } else {
        level
    };
    compress_bytes(plain, level, None).ok()
}

#[cfg(feature = "ext-apcu")]
fn apcu_decode(bytes: &[u8]) -> Option<Vec<u8>> {
    uncompress_bytes(bytes, None).ok()
}
