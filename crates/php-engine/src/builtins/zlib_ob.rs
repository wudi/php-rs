//! `zlib.output_compression` / `ob_gzhandler`: the internal output handler of
//! ext/zlib (zlib.c:php_zlib_output_handler) and its legacy direct-call form.
//!
//! The handler state (`php_zlib_context`) lives in `ExtState::ob_gzhandler_ctx`
//! for the legacy function and in the buffer's own slot for the registered
//! handler, exactly as `ZLIBG(ob_gzhandler)` is separate from the handler the
//! stack allocated.

use zlib_historic::{Encoder, Flush};

use crate::vm::Vm;
use crate::vm::output::{OB_CLEAN, OB_FINAL, OB_FLUSH, OB_START};
use crate::zval::{ZStr, Zval};

use super::zlib::{ENC_DEFLATE, ENC_GZIP, MAX_MEM_LEVEL, deflate_params};

#[derive(Default)]
pub struct ObCtx {
    encoder: Option<Encoder>,
}

impl ObCtx {
    pub fn new() -> Self {
        Self::default()
    }

    fn start(&mut self, level: i64, encoding: i64) -> Option<()> {
        self.encoder = Encoder::new(deflate_params(level, encoding, MAX_MEM_LEVEL.into(), 0)?).ok();
        self.encoder.as_ref().map(|_| ())
    }
}

/// PHP checks the SAPI server array, which is separate from a script's
/// subsequent writes to $_SERVER. The public coding stays unset until use.
pub(crate) fn request_coding(server: &Zval) -> i64 {
    let Zval::Arr(server) = server else { return 0 };
    server
        .query_str(b"HTTP_ACCEPT_ENCODING", |value| {
            let Zval::Str(value) = value else { return 0 };
            let enc = value
                .as_bytes()
                .split(|b| *b == 0)
                .next()
                .unwrap_or_default();
            if enc.windows(4).any(|w| w == b"gzip") {
                ENC_GZIP
            } else if enc.windows(7).any(|w| w == b"deflate") {
                ENC_DEFLATE
            } else {
                0
            }
        })
        .unwrap_or(0)
}

pub fn encoding(vm: &mut Vm) -> Option<i64> {
    if vm.ext.compression_coding == 0 {
        vm.ext.compression_coding = vm.ext.request_coding;
    }
    let coding = vm.ext.compression_coding;
    (coding != 0).then_some(coding)
}

/// `sapi_add_header_ex(..., 1, ...)` + "Vary: Accept-Encoding".
pub fn add_header(vm: &mut Vm, encoding: i64) {
    let line: &[u8] = match encoding {
        ENC_GZIP => b"Content-Encoding: gzip",
        ENC_DEFLATE => b"Content-Encoding: deflate",
        _ => return,
    };
    vm.header_op(line);
    vm.header_op(b"Vary: Accept-Encoding");
}

/// `php_zlib_output_handler_ex` (zlib.c:220) over `output_context`.
/// Returns None on FAILURE (the caller passes the buffer through).
pub fn handler_ex(
    ctx: &mut ObCtx,
    data: &[u8],
    op: i64,
    level: i64,
    encoding: i64,
) -> Option<Vec<u8>> {
    if op & OB_CLEAN != 0 {
        ctx.encoder = None;
        if op & OB_FINAL == 0 {
            ctx.start(level, encoding)?;
        }
        return Some(Vec::new());
    }
    if op & OB_START != 0 {
        ctx.start(level, encoding)?;
    }
    let flush = if op & OB_FINAL != 0 {
        Flush::Finish
    } else if op & OB_FLUSH != 0 {
        Flush::Full
    } else {
        Flush::Sync
    };
    let encoder = ctx.encoder.as_mut()?;
    encoder.deflate(data, flush).ok()?;
    let out = encoder.take_output();
    // An empty repeated flush reports Z_BUF_ERROR. The output handler
    // treats it as a failure and the next pass must start a new stream.
    if out.is_empty()
        || (flush == Flush::Finish && out.len() > super::zlib::buffer_size_guess(data.len()))
    {
        ctx.encoder = None;
        return None;
    }
    if flush == Flush::Finish {
        ctx.encoder = None;
    }
    Some(out)
}

/// The legacy `ob_gzhandler()` body: run the shared `ZLIBG(ob_gzhandler)`
/// context and hand back the compressed bytes.
pub fn legacy_run(vm: &mut Vm, encoding: i64, data: &[u8], flags: i64) -> Option<Vec<u8>> {
    if vm.ext.ob_gzhandler_ctx.is_none() {
        vm.ext.ob_gzhandler_ctx = Some(ObCtx::new());
    }
    let level = vm.ext.output_compression_level;
    let ctx = vm.ext.ob_gzhandler_ctx.as_mut()?;
    let out = handler_ex(ctx, data, flags, level, encoding);
    if out.is_none() {
        // php_zlib_cleanup_ob_gzhandler_mess
        vm.ext.ob_gzhandler_ctx = None;
    }
    out
}

/// `php_zlib_output_handler` (zlib.c:294) as the stack calls it: the handler's
/// own state is the buffer's slot.
pub fn stack_handler(vm: &mut Vm, level: usize, data: &[u8], op: i64) -> Vec<u8> {
    let Some(encoding) = encoding(vm) else {
        // no Accept-Encoding: "Vary" for content that is not compressed at all
        // (unless the whole buffer is discarded)
        if op & OB_START != 0 && op != (OB_START | OB_CLEAN | OB_FINAL) {
            vm.header_op(b"Vary: Accept-Encoding");
        }
        return data.to_vec();
    };
    let comp_level = vm.ext.output_compression_level;
    let mut ctx = vm.ob[level]
        .gz_ctx
        .take()
        .unwrap_or_else(|| Box::new(ObCtx::new()));
    let out = handler_ex(&mut ctx, data, op, comp_level, encoding);
    vm.ob[level].gz_ctx = Some(ctx);
    let Some(out) = out else {
        if !data.is_empty() {
            // PHP_OUTPUT_HANDLER_FAILURE: the caller passes the buffer through
            vm.ob[level].flags |= 0x2000;
            return data.to_vec();
        }
        // a CLEAN|FINAL pass has nothing to hand on and must not clobber the
        // bytes the earlier passes already produced
        return Vec::new();
    };
    // the header goes out once, on the first successful pass
    let clean_only = op & OB_CLEAN != 0;
    let start_not_final = op & OB_START != 0 && op & OB_FINAL == 0;
    if (!clean_only || start_not_final) && !(vm.ob[level].flags & 0x1000 != 0) {
        // ob_start("ob_gzhandler") leaves ZLIBG(output_compression) at 0;
        // only the INI-started buffer carries it
        let in_ini = vm.ob[level].name.as_bytes() == b"zlib output compression";
        if vm.headers_sent || (in_ini && vm.ext.output_compression == 0) {
            if let Some(c) = vm.ob[level].gz_ctx.as_mut() {
                c.encoder = None;
            }
            return data.to_vec();
        }
        add_header(vm, encoding);
        vm.ob[level].flags |= 0x1000;
    }
    out
}

/// Whether `zlib.output_compression` asked for the handler at request start
/// (php_zlib_output_compression_start).
pub fn compression_wanted(vm: &mut Vm) -> bool {
    if vm.ext.output_compression == 0 {
        return false;
    }
    if vm.ext.output_compression == 1 {
        vm.ext.output_compression = 0x4000; // PHP_OUTPUT_HANDLER_DEFAULT_SIZE
    }
    if vm.ext.output_compression != 0 {
        vm.ext.zlib_handler_registered = true;
    }
    encoding(vm).is_some()
}

/// `php_zlib_output_compression_start` from the INI handler: the same steps
/// as request startup, minus the RINIT default bookkeeping.
pub fn start_at_runtime(vm: &mut Vm) {
    if !compression_wanted(vm) {
        return;
    }
    let size = vm.ext.output_compression.max(0) as usize;
    vm.ob_start(None, size, 112, ZStr::from("zlib output compression"));
    start_inner_handler(vm);
}

/// The inner `output_handler` started on top of zlib output compression.
pub fn start_inner_handler(vm: &mut Vm) {
    if vm.ext.zlib_output_handler.is_empty() {
        return;
    }
    let cb = Zval::Str(vm.ext.zlib_output_handler.clone());
    if !vm.is_callable(&cb, None) {
        return;
    }
    let display = crate::vm::calls::callable_name(&cb);
    let chunk = vm.ext.output_compression.max(0) as usize;
    vm.ob_start(Some(cb), chunk, 112, display);
}
