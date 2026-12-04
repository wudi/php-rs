//! main/output.c userland functions.

use super::{arg, has_arg};
use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::func::BuiltinFn;
use crate::vm::Vm;
use crate::vm::ops::to_long;
use crate::zval::{ZStr, Zval};

fn ob_start(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    if vm.ob_lock_error("ob_start") {
        return Zval::Null;
    }
    // php_output_handler_start refuses once php_output_deactivate() has run
    // (main/output.c:541)
    if !vm.output_activated {
        vm.notice("ob_start(): Failed to create buffer");
        return Zval::Bool(false);
    }
    let cb = if has_arg(args, 0) && !arg(args, 0).is_null() {
        Some(arg(args, 0))
    } else {
        None
    };
    #[cfg(feature = "ext-tidy")]
    if vm.extension_registry().find(b"tidy").is_some()
        && matches!(cb.as_ref(), Some(Zval::Str(name)) if name.as_bytes().eq_ignore_ascii_case(b"ob_tidyhandler"))
    {
        if to_long(&arg(args, 1)).max(0) != 0 {
            vm.warn("ob_start(): Cannot use a chunk size for ob_tidyhandler");
            vm.notice("ob_start(): Failed to create buffer");
            return Zval::Bool(false);
        }
        let flags = if has_arg(args, 2) {
            to_long(&arg(args, 2))
        } else {
            112
        };
        super::tidy::start_output(vm, flags);
        return Zval::Bool(true);
    }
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
        let started = vm
            .ob
            .iter()
            .map(|b| b.name.as_bytes())
            .find(|n| *n == b"zlib output compression" || *n == b"ob_gzhandler");
        if let Some(old) = started {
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
            // zend_fcall_info_init's error string, e.g. `class C does not
            // have a method "f"`, is the warning php_output_start_user emits
            let reason = super::funcs::validate_reason(vm, c, 1)
                .unwrap_or_else(|| "no array or string given".to_string());
            vm.warn(format!("ob_start(): {reason}"));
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

fn ob_get_contents(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    match vm.ob.last() {
        Some(b) => Zval::Str(ZStr::from_slice(&b.data)),
        None => Zval::Bool(false),
    }
}

fn ob_get_length(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    match vm.ob.last() {
        Some(b) => Zval::Long(b.data.len() as i64),
        None => Zval::Bool(false),
    }
}

fn ob_get_level(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Long(vm.ob.len() as i64)
}

/// `Failed to flush buffer of NAME (LEVEL)` for an operation the handler's
/// ability flags do not allow (main/output.c:1409).
fn ob_fail(vm: &mut Vm, fname: &str, what: &str, level: usize) -> Zval {
    let name = vm.ob[level].name.to_string_lossy();
    vm.notice(format!(
        "{fname}(): Failed to {what} buffer of {name} ({level})"
    ));
    Zval::Bool(false)
}

fn ob_get_clean(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    let Some(last) = vm.ob.last() else {
        return Zval::Bool(false);
    };
    let level = vm.ob.len() - 1;
    // php_output_get_contents() copies the buffer before the pop
    let contents = ZStr::from_slice(&last.data);
    // php_output_discard() -> php_output_stack_pop(POP_TRY) reports, then
    // ob_get_clean() reports its own failure
    if vm.ob[level].flags & 0x40 == 0 {
        let name = vm.ob[level].name.to_string_lossy();
        vm.notice(format!(
            "ob_get_clean(): Failed to discard buffer of {name} ({level})"
        ));
        vm.notice(format!(
            "ob_get_clean(): Failed to delete buffer of {name} ({level})"
        ));
        return Zval::Str(contents);
    }
    if vm.ob_lock_error("ob_get_clean") {
        return Zval::Bool(false);
    }
    vm.ob_end(false);
    Zval::Str(contents)
}

fn ob_get_flush(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if vm.ob.is_empty() {
        vm.notice(
            "ob_get_flush(): Failed to delete and flush buffer. No buffer to delete or flush",
        );
        return Zval::Bool(false);
    }
    let level = vm.ob.len() - 1;
    let contents = ZStr::from_slice(&vm.ob[level].data);
    if vm.ob[level].flags & 0x40 == 0 {
        let name = vm.ob[level].name.to_string_lossy();
        vm.notice(format!(
            "ob_get_flush(): Failed to send buffer of {name} ({level})"
        ));
        vm.notice(format!(
            "ob_get_flush(): Failed to delete buffer of {name} ({level})"
        ));
        return Zval::Str(contents);
    }
    if vm.ob_lock_error("ob_get_flush") {
        return Zval::Bool(false);
    }
    vm.ob_end(true);
    Zval::Str(contents)
}

fn ob_end_clean(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if vm.ob.is_empty() {
        vm.notice("ob_end_clean(): Failed to delete buffer. No buffer to delete");
        return Zval::Bool(false);
    }
    let level = vm.ob.len() - 1;
    if vm.ob[level].flags & 0x40 == 0 {
        return ob_fail(vm, "ob_end_clean", "discard", level);
    }
    if vm.ob_lock_error("ob_end_clean") {
        return Zval::Bool(false);
    }
    vm.ob_end(false);
    Zval::Bool(true)
}

fn ob_end_flush(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if vm.ob.is_empty() {
        vm.notice(
            "ob_end_flush(): Failed to delete and flush buffer. No buffer to delete or flush",
        );
        return Zval::Bool(false);
    }
    let level = vm.ob.len() - 1;
    if vm.ob[level].flags & 0x40 == 0 {
        return ob_fail(vm, "ob_end_flush", "send", level);
    }
    if vm.ob_lock_error("ob_end_flush") {
        return Zval::Bool(false);
    }
    vm.ob_end(true);
    Zval::Bool(true)
}

fn ob_clean(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if vm.ob.is_empty() {
        vm.notice("ob_clean(): Failed to delete buffer. No buffer to delete");
        return Zval::Bool(false);
    }
    let level = vm.ob.len() - 1;
    if vm.ob[level].flags & 0x10 == 0 {
        return ob_fail(vm, "ob_clean", "delete", level);
    }
    if vm.ob_lock_error("ob_clean") {
        return Zval::Bool(false);
    }
    vm.ob_clean_level(level);
    Zval::Bool(true)
}

fn ob_flush(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    if vm.ob.is_empty() {
        vm.notice("ob_flush(): Failed to flush buffer. No buffer to flush");
        return Zval::Bool(false);
    }
    let lvl = vm.ob.len() - 1;
    if vm.ob[lvl].flags & 0x20 == 0 {
        return ob_fail(vm, "ob_flush", "flush", lvl);
    }
    if vm.ob_lock_error("ob_flush") {
        return Zval::Bool(false);
    }
    vm.ob_flush_level(lvl, 4);
    Zval::Bool(true)
}

fn flush(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    use std::io::Write;
    // `sapi_cgibin_flush` calls `sapi_send_headers` before flushing, so
    // `headers_sent()` is true even when the buffer is empty (GH-12385).
    if vm.sapi_name == "fpm-fcgi" {
        vm.send_headers();
    }
    let _ = vm.out.flush();
    Zval::Null
}

/// `output_add_rewrite_var()` (main/output.c:1614).
fn output_add_rewrite_var(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let name = vm.zval_to_bytes_silent(&arg(args, 0));
    let value = vm.zval_to_bytes_silent(&arg(args, 1));
    crate::builtins::url_scanner::add_var(vm, &name, &value, false);
    Zval::Bool(true)
}

fn output_reset_rewrite_vars(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    crate::builtins::url_scanner::reset_vars(vm, false);
    Zval::Bool(true)
}

fn ob_implicit_flush(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Null
}

fn ob_list_handlers(vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::arr(vm.ob.iter().map(|b| Zval::Str(b.name.clone())).collect())
}

fn ob_get_status(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let full = has_arg(args, 0) && crate::vm::ops::truthy(&arg(args, 0));
    let mk = |b: &crate::vm::ObBuffer, level: usize| -> Zval {
        let mut a = ZArray::new();
        a.set(Key::from("name"), Zval::Str(b.name.clone()));
        a.set(
            Key::from("type"),
            Zval::Long(if b.callback.is_some() { 1 } else { 0 }),
        );
        // Zend's handler->flags: the ability flags plus STARTED|PROCESSED once
        // a user handler ran (main/output.c:1053). 0x100 is our own "START was
        // sent" marker, which handler->flags never carries.
        let mut flags = b.flags & !0x100;
        if b.callback.is_some() {
            if b.flags & 0x100 != 0 {
                flags |= 0x1000 | 0x4000;
            }
            if b.disabled {
                flags |= 0x2000;
            }
        }
        a.set(Key::from("flags"), Zval::Long(i64::from(flags & 0xffff)));
        a.set(Key::from("level"), Zval::Long(level as i64));
        a.set(Key::from("chunk_size"), Zval::Long(b.chunk_size as i64));
        // `handler->buffer.size`: the real capacity, grown in whole
        // PHP_OUTPUT_HANDLER_INITBUF_SIZE steps by `ob_append`
        a.set(
            Key::from("buffer_size"),
            Zval::Long(b.data.capacity() as i64),
        );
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

fn print_dummy(_vm: &mut Vm, _args: &mut CallArgs) -> Zval {
    Zval::Long(1)
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("standard", ob_start(
        php_param!(callback: none = php_default!(null)),
        php_param!(chunk_size: int = php_default!(0)),
        php_param!(flags: int = php_constant_default!(PHP_OUTPUT_HANDLER_STDFLAGS))
    ) -> bool),
    php_function!("standard", ob_get_contents() -> (false|string)),
    php_function!("standard", ob_get_length() -> (false|int)),
    php_function!("standard", ob_get_level() -> int),
    php_function!("standard", ob_get_clean() -> (false|string)),
    php_function!("standard", ob_get_flush() -> (false|string)),
    php_function!("standard", ob_end_clean() -> bool),
    php_function!("standard", ob_end_flush() -> bool),
    php_function!("standard", ob_clean() -> bool),
    php_function!("standard", ob_flush() -> bool),
    php_function!("standard", flush() -> void),
    php_function!("standard", output_add_rewrite_var(php_param!(name: string), php_param!(value: string)) -> bool),
    php_function!("standard", output_reset_rewrite_vars() -> bool),
    php_function!("standard", ob_implicit_flush(php_param!(enable: bool = php_default!(true))) -> void),
    php_function!("standard", ob_list_handlers() -> array),
    php_function!("standard", ob_get_status(php_param!(full_status: bool = php_default!(false))) -> array),
];

#[allow(dead_code)]
fn _u() -> BuiltinFn {
    print_dummy
}
