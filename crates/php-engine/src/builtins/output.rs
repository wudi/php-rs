//! main/output.c userland functions.

use super::{arg, has_arg};
use crate::array::{Key, ZArray};
use crate::func::BuiltinFn;
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

fn ob_start(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    if vm.ob_start_locked("ob_start") {
        return Zval::Null;
    }
    let cb = if has_arg(args, 0) && !arg(args, 0).is_null() {
        Some(arg(args, 0))
    } else {
        None
    };
    let mut name = ZStr::from("default output handler");
    // ob_iconv_handler is an internal handler alias, not a callable
    let internal_iconv = matches!(cb.as_ref(), Some(Zval::Str(s))
        if s.as_bytes().eq_ignore_ascii_case(b"ob_iconv_handler"));
    if internal_iconv {
        name = ZStr::from("ob_iconv_handler");
        let flags = if has_arg(args, 2) {
            to_long(&arg(args, 2))
        } else {
            112
        };
        vm.ob_start(
            None,
            if has_arg(args, 1) {
                to_long(&arg(args, 1)).max(0) as usize
            } else {
                0
            },
            flags,
            name,
        );
        return Zval::Bool(true);
    }
    // ob_gzhandler is an internal handler alias, not a user callback: the
    // stack runs zlib's handler under that name (zlib.c:php_zlib_output_conflict_check)
    let internal_zlib = matches!(cb.as_ref(), Some(Zval::Str(s))
        if s.as_bytes().eq_ignore_ascii_case(b"ob_gzhandler"));
    if internal_zlib {
        let chunk = if has_arg(args, 1) {
            to_long(&arg(args, 1)).max(0) as usize
        } else {
            0
        };
        let flags = if has_arg(args, 2) {
            to_long(&arg(args, 2))
        } else {
            112
        };
        let started: Vec<&[u8]> = vm
            .ob
            .iter()
            .map(|b| b.name.as_bytes())
            .filter(|n| *n == b"zlib output compression" || *n == b"ob_gzhandler")
            .collect();
        for old in started {
            if old == b"ob_gzhandler" {
                vm.warn("ob_start(): Output handler 'ob_gzhandler' cannot be used twice");
            } else {
                vm.warn("ob_start(): Output handler 'ob_gzhandler' conflicts with 'zlib output compression'");
            }
            vm.notice("ob_start(): Failed to create buffer");
            return Zval::Bool(false);
        }
        vm.ob_start(None, chunk, flags & !0xf00f, ZStr::from("ob_gzhandler"));
        return Zval::Bool(true);
    }
    if let Some(c) = &cb {
        if !vm.is_callable(c, None) {
            vm.warn("ob_start(): Invalid callback, no array or string given");
            vm.notice("ob_start(): Failed to create buffer");
            return Zval::Bool(false);
        }
        name = crate::vm::calls::callable_name(c);
        if let Zval::Obj(o) = c {
            // zend_fcall_info_init names a closure by its "{closure:file:line}"
            if let Some(n) = Vm::closure_data(o, |cd| cd.func.name.clone()) {
                name = n;
            }
        }
    }
    let chunk = if has_arg(args, 1) {
        to_long(&arg(args, 1)).max(0) as usize
    } else {
        0
    };
    let flags = if has_arg(args, 2) {
        to_long(&arg(args, 2))
    } else {
        112
    };
    // a user handler keeps only the ability flags, plus USER for named ones;
    // the default handler is internal, so it keeps `flags` verbatim
    let flags = if cb.is_some() {
        (flags & !0xf00f) | 1
    } else {
        flags
    };
    vm.ob_start(cb, chunk, flags, name);
    Zval::Bool(true)
}

fn ob_get_contents(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    match vm.ob.last() {
        Some(b) => Zval::Str(ZStr::from_slice(&b.data)),
        None => Zval::Bool(false),
    }
}

fn ob_get_length(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    match vm.ob.last() {
        Some(b) => Zval::Long(b.data.len() as i64),
        None => Zval::Bool(false),
    }
}

fn ob_get_level(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    Zval::Long(vm.ob.len() as i64)
}

fn ob_get_clean(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    if vm.ob.is_empty() {
        return Zval::Bool(false);
    }
    match vm.ob_end(false) {
        Some(d) => Zval::Str(ZStr::new(d)),
        None => Zval::Bool(false),
    }
}

fn ob_get_flush(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    if vm.ob.is_empty() {
        vm.notice(
            "ob_get_flush(): Failed to delete and flush buffer. No buffer to delete or flush",
        );
        return Zval::Bool(false);
    }
    match vm.ob_end(true) {
        Some(d) => Zval::Str(ZStr::new(d)),
        None => Zval::Bool(false),
    }
}

fn ob_end_clean(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    if vm.ob.is_empty() {
        vm.notice("ob_end_clean(): Failed to delete buffer. No buffer to delete");
        return Zval::Bool(false);
    }
    vm.ob_end(false);
    Zval::Bool(true)
}

fn ob_end_flush(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    if vm.ob.is_empty() {
        vm.notice(
            "ob_end_flush(): Failed to delete and flush buffer. No buffer to delete or flush",
        );
        return Zval::Bool(false);
    }
    vm.ob_end(true);
    Zval::Bool(true)
}

fn ob_clean(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    if vm.ob.is_empty() {
        vm.notice("ob_clean(): Failed to delete buffer. No buffer to delete");
        return Zval::Bool(false);
    }
    let level = vm.ob.len() - 1;
    vm.ob_clean_level(level);
    Zval::Bool(true)
}

fn ob_flush(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    if vm.ob.is_empty() {
        vm.notice("ob_flush(): Failed to flush buffer. No buffer to flush");
        return Zval::Bool(false);
    }
    let lvl = vm.ob.len() - 1;
    vm.ob_flush_level(lvl, 4);
    Zval::Bool(true)
}

fn flush(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    use std::io::Write;
    let _ = vm.out.flush();
    Zval::Null
}

/// `output_add_rewrite_var()` (main/output.c:1614).
fn output_add_rewrite_var(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let value = vm.zval_to_bytes_silent(&arg(args, 1));
    crate::builtins::url_scanner::add_var(vm, &name, &value, false);
    Zval::Bool(true)
}

fn output_reset_rewrite_vars(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    crate::builtins::url_scanner::reset_vars(vm, false);
    Zval::Bool(true)
}

fn ob_implicit_flush(_vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    Zval::Null
}

fn ob_list_handlers(vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    Zval::arr(vm.ob.iter().map(|b| Zval::Str(b.name.clone())).collect())
}

fn ob_get_status(vm: &mut Vm, args: &mut [Zval]) -> Zval {
    let full = has_arg(args, 0) && crate::vm::ops::truthy(&arg(args, 0));
    let mk = |b: &crate::vm::ObBuffer, level: usize| -> Zval {
        let mut a = ZArray::new();
        a.set(Key::from("name"), Zval::Str(b.name.clone()));
        a.set(
            Key::from("type"),
            Zval::Long(if b.callback.is_some() { 1 } else { 0 }),
        );
        a.set(Key::from("flags"), Zval::Long(b.flags & 0xffff));
        a.set(Key::from("level"), Zval::Long(level as i64));
        a.set(Key::from("chunk_size"), Zval::Long(b.chunk_size as i64));
        // PHP_OUTPUT_HANDLER_INITBUF_SIZE: chunk rounded up to 4096, or 16384
        let size = if b.chunk_size > 0 {
            (b.chunk_size.div_ceil(0x1000) * 0x1000) as i64
        } else {
            0x4000
        };
        a.set(Key::from("buffer_size"), Zval::Long(size));
        a.set(Key::from("buffer_used"), Zval::Long(b.data.len() as i64));
        Zval::arr(a)
    };
    if full {
        return Zval::arr(vm.ob.iter().enumerate().map(|(i, b)| mk(b, i)).collect());
    }
    match vm.ob.last() {
        Some(b) => mk(b, vm.ob.len() - 1),
        None => Zval::new_arr(),
    }
}

fn print_dummy(_vm: &mut Vm, _args: &mut [Zval]) -> Zval {
    Zval::Long(1)
}

/// ext/zlib `ob_gzhandler`: without an `Accept-Encoding` the handler refuses
/// to run and the buffer stays uncompressed, so the data passes through.
fn ob_gzhandler(_vm: &mut Vm, args: &mut [Zval]) -> Zval {
    match arg(args, 0) {
        Zval::Str(s) => Zval::Str(s),
        _ => Zval::Bool(false),
    }
}

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("ob_start", ob_start),
    ("ob_get_contents", ob_get_contents),
    ("ob_get_length", ob_get_length),
    ("ob_get_level", ob_get_level),
    ("ob_get_clean", ob_get_clean),
    ("ob_get_flush", ob_get_flush),
    ("ob_end_clean", ob_end_clean),
    ("ob_end_flush", ob_end_flush),
    ("ob_clean", ob_clean),
    ("ob_flush", ob_flush),
    ("flush", flush),
    ("output_add_rewrite_var", output_add_rewrite_var),
    ("output_reset_rewrite_vars", output_reset_rewrite_vars),
    ("ob_implicit_flush", ob_implicit_flush),
    ("ob_list_handlers", ob_list_handlers),
    ("ob_get_status", ob_get_status),
    ("ob_gzhandler", ob_gzhandler),
];

#[allow(dead_code)]
fn _u() -> BuiltinFn {
    print_dummy
}
