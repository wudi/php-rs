//! PECL brotli 0.21.1 over the vendored C library.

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

use super::common::{
    FALSE, accept_encoding, context_object, long_arg, obj_of_class, opt_string_arg, string_arg, zs,
};

pub(super) const MIME_EXCLUDE: &str = "video/*, audio/*, image/png, image/gif, image/jpeg, image/jxl, image/jp2, image/jpm, image/webp, image/avif, image/x-icon, image/vnd.microsoft.icon, font/woff, application/font-woff, application/x-font-woff, font/woff2, application/pdf, application/x-pdf, application/zip, application/x-zip, application/zip-compressed, application/x-zip-compressed, application/7z-compressed, application/x-7z-compressed, application/vnd.rar, application/x-vnd.rar, application/gzip, application/x-gzip, application/zstd, application/x-zstd, application/br, application/x-br, application/lz4, application/x-lz4, application/bzip2, application/x-bzip2";
const LEVEL_DEFAULT: i64 = 11;

const CONSTANTS: &[ConstantDefinition] = &[
    ConstantDefinition {
        name: "BROTLI_GENERIC",
        value: ConstantValue::Integer(0),
    },
    ConstantDefinition {
        name: "BROTLI_TEXT",
        value: ConstantValue::Integer(1),
    },
    ConstantDefinition {
        name: "BROTLI_FONT",
        value: ConstantValue::Integer(2),
    },
    ConstantDefinition {
        name: "BROTLI_COMPRESS_LEVEL_MIN",
        value: ConstantValue::Integer(0),
    },
    ConstantDefinition {
        name: "BROTLI_COMPRESS_LEVEL_MAX",
        value: ConstantValue::Integer(11),
    },
    ConstantDefinition {
        name: "BROTLI_COMPRESS_LEVEL_DEFAULT",
        value: ConstantValue::Integer(LEVEL_DEFAULT),
    },
    ConstantDefinition {
        name: "BROTLI_PROCESS",
        value: ConstantValue::Integer(0),
    },
    ConstantDefinition {
        name: "BROTLI_FLUSH",
        value: ConstantValue::Integer(1),
    },
    ConstantDefinition {
        name: "BROTLI_FINISH",
        value: ConstantValue::Integer(2),
    },
    ConstantDefinition {
        name: "BROTLI_DICTIONARY_SUPPORT",
        value: ConstantValue::Bool(true),
    },
    ConstantDefinition {
        name: "BROTLI_VERSION_NUMBER",
        value: ConstantValue::Integer(1 << 24),
    },
    ConstantDefinition {
        name: "BROTLI_VERSION_TEXT",
        value: ConstantValue::Bytes(b"1.0.0"),
    },
];

const INI: &[IniDefinition] = &[
    IniDefinition {
        name: "brotli.output_compression",
        default: Some(b"0"),
        access: IniAccess::ALL,
        on_modify: None,
    },
    IniDefinition {
        name: "brotli.output_compression_level",
        default: Some(b"11"),
        access: IniAccess::ALL,
        on_modify: None,
    },
    IniDefinition {
        name: "brotli.output_compression_exclude_types",
        default: Some(b""),
        access: IniAccess::ALL,
        on_modify: None,
    },
    IniDefinition {
        name: "brotli.output_compression_dict",
        default: Some(b""),
        access: IniAccess::ALL,
        on_modify: None,
    },
    IniDefinition {
        name: "brotli.apcu_compression_level",
        default: Some(b"11"),
        access: IniAccess::ALL,
        on_modify: None,
    },
];

static FUNCTIONS: &[FunctionDefinition] = ext_functions! {
    brotli_compress "(string $data, int $level = BROTLI_COMPRESS_LEVEL_DEFAULT, int $mode = BROTLI_GENERIC, ?string $dict = null): string|false",
    brotli_uncompress "(string $data, ?string $dict = null): string|false",
    brotli_compress_init "(int $level = BROTLI_COMPRESS_LEVEL_DEFAULT, int $mode = BROTLI_GENERIC, ?string $dict = null): Brotli\\Compress\\Context|false",
    brotli_compress_add "(Brotli\\Compress\\Context $context, string $data, int $mode = BROTLI_FLUSH): string|false",
    brotli_uncompress_init "(?string $dict = null): Brotli\\UnCompress\\Context|false",
    brotli_uncompress_add "(Brotli\\UnCompress\\Context $context, string $data, int $mode = BROTLI_FLUSH): string|false",
    Brotli::compress "(string $data, int $level = \\BROTLI_COMPRESS_LEVEL_DEFAULT, int $mode = \\BROTLI_GENERIC, ?string $dict = null): string|false" => brotli_compress,
    Brotli::uncompress "(string $data, ?string $dict = null): string|false" => brotli_uncompress,
    Brotli::compress_init "(int $level = \\BROTLI_COMPRESS_LEVEL_DEFAULT, int $mode = \\BROTLI_GENERIC, ?string $dict = null): \\Brotli\\Compress\\Context|false" => brotli_compress_init,
    Brotli::compress_add "(\\Brotli\\Compress\\Context $context, string $data, int $mode = \\BROTLI_FLUSH): string|false" => brotli_compress_add,
    Brotli::uncompress_init "(?string $dict = null): \\Brotli\\UnCompress\\Context|false" => brotli_uncompress_init,
    Brotli::uncompress_add "(\\Brotli\\UnCompress\\Context $context, string $data, int $mode = \\BROTLI_FLUSH): string|false" => brotli_uncompress_add,
    ob_brotli_handler "(string $data, int $flags): string|false",
};

static COMPRESS_HANDLERS: BuiltinClass = BuiltinClass {
    no_new: true,
    no_clone: true,
    ctor_error: Some(
        "Cannot directly construct Brotli\\Compress\\Context, use brotli_compress_init() instead",
    ),
    create: Some(create_compress_ctx),
    ..BuiltinClass::new("brotli\\compress\\context", &[])
};

static UNCOMPRESS_HANDLERS: BuiltinClass = BuiltinClass {
    no_new: true,
    no_clone: true,
    ctor_error: Some(
        "Cannot directly construct Brotli\\UnCompress\\Context, use brotli_uncompress_init() instead",
    ),
    create: Some(create_uncompress_ctx),
    ..BuiltinClass::new("brotli\\uncompress\\context", &[])
};

static CLASSES: &[ClassDefinition] = &[
    ClassDefinition {
        name: "Brotli\\Compress\\Context",
        declaration: "namespace Brotli\\Compress; /** @not-serializable */ final class Context {}",
        handlers: &COMPRESS_HANDLERS,
        clone: None,
    },
    ClassDefinition {
        name: "Brotli\\UnCompress\\Context",
        declaration: "namespace Brotli\\UnCompress; /** @not-serializable */ final class Context {}",
        handlers: &UNCOMPRESS_HANDLERS,
        clone: None,
    },
];

pub(super) const BROTLI: ExtensionDefinition = ExtensionDefinition::new("brotli")
    .with_version(|| "0.21.1")
    .with_info(|vm, _| {
        super::common::info_rows(vm, "brotli", &[
            ("Extension version", "0.21.1"),
            ("Brotli library", "bundled"),
            ("Brotli library version", "1.1.0"),
            ("Dictionary support", "enabled"),
            ("APCu serializer support", "not built"),
            ("Built-in output compression exclusions", MIME_EXCLUDE),
        ])
    })
    .with_constants(CONSTANTS)
    .with_ini(INI)
    .with_functions(FUNCTIONS)
    .with_classes(CLASSES)
    .with_process_init(|_| {
        #[cfg(feature = "ext-apcu")]
        super::common::register_apcu_codec("brotli", apcu_encode, apcu_decode);
        Ok(crate::extension::ProcessData::new(|| ()))
    });

struct CompressCtx {
    encoder: Option<super::brotli_ffi::CEncoder>,
}

struct UncompressCtx {
    decoder: Option<super::brotli_ffi::CDecoder>,
    finished: bool,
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
    Extra::Native(Box::new(RefCell::new(UncompressCtx {
        decoder: None,
        finished: false,
    })))
}

fn check_level_mode(vm: &mut Vm, level: i64, mode: i64, fail_prefix: bool) -> bool {
    if !(0..=11).contains(&level) {
        let name = vm.current_function_name();
        let msg = if fail_prefix {
            format!("failed to compression level ({level}): must be within 0..11")
        } else {
            format!(
                "brotli: set compression level ({level}) to BROTLI_COMPRESS_LEVEL_DEFAULT: must be within 0..11"
            )
        };
        vm.docref_warning(&name, msg.as_bytes());
        return false;
    }
    if !(0..=2).contains(&mode) {
        let name = vm.current_function_name();
        let msg = if fail_prefix {
            format!(
                "failed to compression mode ({mode}): must be BROTLI_GENERIC(0)|BROTLI_TEXT(1)|BROTLI_FONT(2)"
            )
        } else {
            format!(
                "brotli: set compression mode ({mode}) to BROTLI_GENERIC: must be BROTLI_GENERIC(0)|BROTLI_TEXT(1)|BROTLI_FONT(2)"
            )
        };
        vm.docref_warning(&name, msg.as_bytes());
        return false;
    }
    true
}

fn reject_dict(_vm: &mut Vm, _dict: &Option<crate::zval::ZStr>) -> bool {
    false
}

fn encoder_op(mode: i64) -> Option<i32> {
    match mode {
        0..=2 => Some(mode as i32),
        _ => None,
    }
}

pub(super) fn compress_bytes(input: &[u8], level: i64, mode: i64) -> Option<Vec<u8>> {
    super::brotli_ffi::compress_bytes(input, level, mode, None)
}

fn brotli_compress(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(input) = string_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let level = long_arg(args, 1, LEVEL_DEFAULT);
    let mode = long_arg(args, 2, 0);
    if !check_level_mode(vm, level, mode, true) {
        return FALSE;
    }
    let Some(dict) = opt_string_arg(vm, args, 3) else {
        return Zval::Null;
    };
    if reject_dict(vm, &dict) {
        return FALSE;
    }
    let packed = super::brotli_ffi::compress_bytes(
        input.as_bytes(),
        level,
        mode,
        dict.as_ref().map(|d| d.as_bytes()),
    );
    match packed {
        Some(out) => zs(out),
        None => {
            let name = vm.current_function_name();
            vm.docref_warning(&name, b"failed to compress");
            FALSE
        }
    }
}

fn brotli_uncompress(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(input) = string_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let Some(dict) = opt_string_arg(vm, args, 1) else {
        return Zval::Null;
    };
    if reject_dict(vm, &dict) {
        return FALSE;
    }
    let plain =
        super::brotli_ffi::uncompress_bytes(input.as_bytes(), dict.as_ref().map(|d| d.as_bytes()));
    match plain {
        Some(out) => zs(out),
        None => {
            let name = vm.current_function_name();
            vm.docref_warning(&name, b"failed to uncompress");
            FALSE
        }
    }
}

fn brotli_compress_init(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let level = long_arg(args, 0, LEVEL_DEFAULT);
    let mode = long_arg(args, 1, 0);
    if !check_level_mode(vm, level, mode, true) {
        return FALSE;
    }
    let Some(dict) = opt_string_arg(vm, args, 2) else {
        return Zval::Null;
    };
    if reject_dict(vm, &dict) {
        return FALSE;
    }
    let Some(obj) = context_object(vm, b"brotli\\compress\\context") else {
        return FALSE;
    };
    let encoder =
        super::brotli_ffi::CEncoder::new(level, mode, dict.as_ref().map(|d| d.as_bytes()));
    if encoder.is_none() {
        return FALSE;
    }
    obj.native::<RefCell<CompressCtx>, _>(|c| {
        c.borrow_mut().encoder = encoder;
    });
    Zval::Obj(obj)
}

fn brotli_compress_add(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = obj_of_class(vm, args, 0, "Brotli\\Compress\\Context") else {
        return Zval::Null;
    };
    let Some(input) = string_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let mode = long_arg(args, 2, 1);
    let Some(op) = encoder_op(mode) else {
        let name = vm.current_function_name();
        vm.docref_warning(
            &name,
            format!(
                "failed to compression mode ({mode}): must be BROTLI_PROCESS(0)|BROTLI_FLUSH(1)|BROTLI_FINISH(2)"
            )
            .as_bytes(),
        );
        return FALSE;
    };
    let result = obj.native::<RefCell<CompressCtx>, _>(|c| {
        let mut ctx = c.borrow_mut();
        let encoder = ctx.encoder.as_mut()?;
        encoder.compress(input.as_bytes(), op)
    });
    match result {
        Some(Some(out)) => zs(out),
        _ => {
            let name = vm.current_function_name();
            vm.docref_warning(&name, b"failed to incremental compress");
            FALSE
        }
    }
}

fn brotli_uncompress_init(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(dict) = opt_string_arg(vm, args, 0) else {
        return Zval::Null;
    };
    if reject_dict(vm, &dict) {
        return FALSE;
    }
    let Some(obj) = context_object(vm, b"brotli\\uncompress\\context") else {
        return FALSE;
    };
    obj.native::<RefCell<UncompressCtx>, _>(|c| {
        let mut ctx = c.borrow_mut();
        ctx.decoder = super::brotli_ffi::CDecoder::new(dict.as_ref().map(|d| d.as_bytes()));
        ctx.finished = false;
    });
    if obj
        .native::<RefCell<UncompressCtx>, _>(|c| c.borrow().decoder.is_none())
        .unwrap_or(true)
    {
        return FALSE;
    }
    Zval::Obj(obj)
}

fn brotli_uncompress_add(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(obj) = obj_of_class(vm, args, 0, "Brotli\\UnCompress\\Context") else {
        return Zval::Null;
    };
    let Some(input) = string_arg(vm, args, 1) else {
        return Zval::Null;
    };
    let mode = long_arg(args, 2, 1);
    if encoder_op(mode).is_none() {
        let name = vm.current_function_name();
        vm.docref_warning(
            &name,
            format!("mode ({mode}) must be BROTLI_PROCESS(0)|BROTLI_FLUSH(1)|BROTLI_FINISH(2)")
                .as_bytes(),
        );
        return FALSE;
    }
    if input.is_empty() && mode != 2 {
        return zs(Vec::new());
    }
    let finish = mode == 2;
    let result = obj.native::<RefCell<UncompressCtx>, _>(|c| {
        let mut ctx = c.borrow_mut();
        if ctx.finished {
            return Ok(Vec::new());
        }
        let Some(decoder) = ctx.decoder.as_mut() else {
            return Err(());
        };
        let (out, _, done) = decoder.feed(input.as_bytes()).ok_or(())?;
        if finish && !done {
            return Err(());
        }
        if done || finish {
            ctx.finished = true;
        }
        Ok(out)
    });
    match result {
        Some(Ok(out)) => zs(out),
        _ => {
            let name = vm.current_function_name();
            vm.docref_warning(&name, b"failed to uncompress");
            FALSE
        }
    }
}

fn ob_brotli_handler(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let Some(data) = string_arg(vm, args, 0) else {
        return Zval::Null;
    };
    let flags = long_arg(args, 1, 0);
    if !accept_encoding(vm, b"br") {
        return FALSE;
    }
    if flags & crate::vm::output::OB_START != 0 {
        vm.header_op(b"Content-Encoding: br");
        vm.header_op(b"Vary: Accept-Encoding");
    }
    match compress_bytes(data.as_bytes(), LEVEL_DEFAULT, 0) {
        Some(out) => zs(out),
        None => FALSE,
    }
}

#[cfg(feature = "ext-apcu")]
fn apcu_encode(vm: &mut Vm, plain: &[u8]) -> Option<Vec<u8>> {
    let mut level = crate::builtins::ext_kit::ini_int(vm, "brotli.apcu_compression_level");
    if !(0..=11).contains(&level) {
        level = LEVEL_DEFAULT;
    }
    compress_bytes(plain, level, 0)
}

#[cfg(feature = "ext-apcu")]
fn apcu_decode(bytes: &[u8]) -> Option<Vec<u8>> {
    super::brotli_ffi::uncompress_bytes(bytes, None)
}
