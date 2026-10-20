//! Error handling, backtraces, ini, shutdown, runtime info.

use super::{arg, has_arg};
use crate::array::{Key, ZArray};
use crate::func::BuiltinFn;
use crate::vm::ops::to_long;
use crate::vm::{E, Vm};
use crate::zval::{ZStr, Zval};

fn error_reporting(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let old = vm.error_reporting;
    if has_arg(a, 0) && !arg(a, 0).is_null() {
        vm.error_reporting = to_long(&arg(a, 0));
        vm.ext.ini_error_reporting = Some(vm.error_reporting);
    }
    Zval::Long(old)
}

fn set_error_handler(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let cb = arg(a, 0);
    if !cb.is_null() && !vm.is_callable(&cb, None) {
        vm.type_error(format!(
            "set_error_handler(): Argument #1 ($callback) must be a valid callback or null, {}",
            match &cb {
                Zval::Str(s) => format!(
                    "function \"{}\" not found or invalid function name",
                    s.to_string_lossy()
                ),
                _ => "no array or string given".into(),
            }
        ));
        return Zval::Null;
    }
    let mask = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        E::ALL
    };
    let old = vm
        .error_handlers
        .last()
        .map(|(h, _)| h.clone())
        .unwrap_or(Zval::Null);
    vm.error_handlers.push((cb, mask));
    old
}

fn restore_error_handler(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    vm.error_handlers.pop();
    Zval::Bool(true)
}

fn get_error_handler(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    vm.error_handlers
        .last()
        .map(|(handler, _)| handler.clone())
        .unwrap_or(Zval::Null)
}

fn set_exception_handler(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let cb = arg(a, 0);
    if !cb.is_null() && !vm.is_callable(&cb, None) {
        vm.type_error(format!(
            "set_exception_handler(): Argument #1 ($callback) must be a valid callback or null, {}",
            match &cb {
                Zval::Str(s) => format!(
                    "function \"{}\" not found or invalid function name",
                    s.to_string_lossy()
                ),
                _ => "no array or string given".into(),
            }
        ));
        return Zval::Null;
    }
    let old = vm.exception_handlers.last().cloned().unwrap_or(Zval::Null);
    vm.exception_handlers.push(cb);
    old
}

fn restore_exception_handler(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    vm.exception_handlers.pop();
    Zval::Bool(true)
}

fn get_exception_handler(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    vm.exception_handlers.last().cloned().unwrap_or(Zval::Null)
}

fn trigger_error(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let msg = match arg(a, 0) {
        Zval::Str(s) => s,
        v => vm.to_zstr(&v).unwrap_or_default(),
    };
    let level = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        E::USER_NOTICE
    };
    match level {
        E::USER_ERROR => {
            vm.deprecated("Passing E_USER_ERROR to trigger_error() is deprecated since 8.4, throw an exception or call exit with a string message instead");
        }
        E::USER_WARNING | E::USER_NOTICE | E::USER_DEPRECATED => {}
        _ => {
            vm.arg_value_error(
                2,
                "must be one of E_USER_ERROR, E_USER_WARNING, E_USER_NOTICE, or E_USER_DEPRECATED",
            );
            return Zval::Null;
        }
    }
    let (f, l) = vm.current_location();
    vm.error_at_bytes(level, &msg, f, l);
    Zval::Bool(true)
}

fn error_log(_vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let m = match arg(a, 0) {
        Zval::Str(s) => s,
        _ => ZStr::empty(),
    };
    eprintln!("{}", String::from_utf8_lossy(&m));
    Zval::Bool(true)
}

fn error_get_last(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    match &vm.last_error {
        Some((t, m, f, l)) => {
            let mut a = ZArray::new();
            a.set(Key::from("type"), Zval::Long(*t));
            a.set(Key::from("message"), Zval::from(m.as_str()));
            a.set(Key::from("file"), Zval::Str(f.clone()));
            a.set(Key::from("line"), Zval::Long(*l as i64));
            Zval::arr(a)
        }
        None => Zval::Null,
    }
}

fn error_clear_last(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    vm.last_error = None;
    Zval::Null
}

fn debug_backtrace(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let opts = if has_arg(a, 0) {
        to_long(&arg(a, 0))
    } else {
        1
    };
    let limit = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        0
    };
    let mut bt = vm.debug_backtrace(1, opts & 1 != 0, opts & 2 != 0);
    if limit > 0 && bt.len() as i64 > limit {
        let entries: Vec<Zval> = bt.values().take(limit as usize).cloned().collect();
        bt = ZArray::from_list(entries);
    }
    Zval::arr(bt)
}

fn debug_print_backtrace(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let opts = if has_arg(a, 0) {
        to_long(&arg(a, 0))
    } else {
        0
    };
    let limit = if has_arg(a, 1) {
        to_long(&arg(a, 1))
    } else {
        0
    };
    let mut bt = vm.debug_backtrace(1, false, opts & 2 != 0);
    if limit > 0 && bt.len() as i64 > limit {
        let entries: Vec<Zval> = bt.values().take(limit as usize).cloned().collect();
        bt = ZArray::from_list(entries);
    }
    let s = crate::vm::errors::trace_to_bytes(vm, &bt);
    // drop the trailing "{main}" line like debug_print_backtrace does
    let mut s = s;
    if let Some(p) = s.windows(7).rposition(|w| w == b"{main}") {
        // "#N {main}" is not printed
        let start = s[..p].iter().rposition(|&c| c == b'#').unwrap_or(p);
        s.truncate(start);
    }
    vm.echo_bytes(&s);
    Zval::Null
}

fn register_shutdown_function(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let cb = arg(a, 0);
    if !vm.is_callable(&cb, None) {
        vm.type_error(format!(
            "register_shutdown_function(): Argument #1 ($callback) must be a valid callback, {}",
            match &cb {
                Zval::Str(s) => format!(
                    "function \"{}\" not found or invalid function name",
                    s.to_string_lossy()
                ),
                _ => "no array or string given".into(),
            }
        ));
        return Zval::Null;
    }
    let rest: Vec<Zval> = a[1..].to_vec();
    vm.shutdown_functions.push((cb, rest));
    Zval::Null
}

fn ini_get(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let n = vm.zval_to_bytes_silent(&arg(a, 0));
    if let Some(v) = vm.ini.get(n.as_slice()) {
        return Zval::Str(v.clone());
    }
    match ini_default(&n) {
        Some(v) => Zval::from(v),
        None => Zval::Bool(false),
    }
}

pub fn ini_default(n: &[u8]) -> Option<&'static str> {
    Some(match n {
        b"display_errors" => "1",
        b"log_errors" => "0",
        b"error_reporting" => "",
        b"html_errors" => "0",
        b"precision" => "14",
        b"serialize_precision" => "-1",
        b"unserialize_max_depth" => "4096",
        b"unserialize_callback_func" => "",
        b"memory_limit" => "128M",
        b"zend.assertions" => "1",
        b"assert.active" => "1",
        b"assert.exception" => "1",
        b"max_execution_time" => "0",
        b"default_charset" => "UTF-8",
        b"include_path" => ".:/usr/share/php",
        b"date.timezone" => "UTC",
        b"short_open_tag" => "1",
        b"output_buffering" => "0",
        b"implicit_flush" => "1",
        b"error_log" => "",
        b"arg_separator.output" => "&",
        b"zend.exception_ignore_args" => "0",
        b"zend.exception_string_param_max_len" => "15",
        b"auto_detect_line_endings" => "0",
        b"default_socket_timeout" => "60",
        b"pcre.backtrack_limit" => "1000000",
        b"pcre.recursion_limit" => "100000",
        b"pcre.jit" => "1",
        b"session.save_handler" => "files",
        b"allow_url_fopen" => "1",
        b"user_agent" => "",
        b"open_basedir" => "",
        b"disable_functions" => "",
        b"max_input_time" => "-1",
        b"register_argc_argv" => "1",
        b"ignore_repeated_errors" => "0",
        b"track_errors" => "0",
        b"xmlrpc_errors" => "0",
        b"docref_root" => "",
        b"error_prepend_string" => "",
        b"error_append_string" => "",
        b"auto_prepend_file" => "",
        b"auto_append_file" => "",
        b"mbstring.language" => "neutral",
        b"zend.enable_gc" => "1",
        b"internal_encoding" => "",
        b"input_encoding" => "",
        b"output_encoding" => "",
        b"variables_order" => "EGPCS",
        b"opcache.enable" => "1",
        b"opcache.enable_cli" => "0",
        b"opcache.jit" => "disable",
        _ => return None,
    })
}

/// `-d name=value` on the command line (INI_SYSTEM changes allowed).
pub fn startup_ini(vm: &mut Vm, name: &str, value: &str) {
    match name {
        "zend.assertions" => {
            vm.assertions = value.trim().parse().unwrap_or(1);
            vm.ini.insert(ZStr::from(name), ZStr::from(value));
        }
        "zend.enable_gc" => {
            crate::vm::gc::set_enabled(!matches!(value.trim(), "0" | "" | "off" | "Off" | "false"));
            vm.ini.insert(ZStr::from(name), ZStr::from(value));
        }
        _ => {
            let mut a = [Zval::from(name), Zval::from(value)];
            let _ = ini_set(vm, &mut a);
            if vm.ini.get(name.as_bytes()).is_none() {
                vm.ini.insert(ZStr::from(name), ZStr::from(value));
            }
        }
    }
}

fn ini_set(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let n = vm.zval_to_bytes_silent(&arg(a, 0));
    let v = arg(a, 1);
    let vs = match &v {
        Zval::Null => ZStr::empty(),
        Zval::Bool(b) => ZStr::from(if *b { "1" } else { "" }),
        other => vm.to_zstr(other).unwrap_or_default(),
    };
    let old = match vm.ini.get(n.as_slice()) {
        Some(o) => Zval::Str(o.clone()),
        None => match ini_default(&n) {
            Some(d) => Zval::from(d),
            None => return Zval::Bool(false),
        },
    };
    match n.as_slice() {
        b"precision" => vm.precision = to_long(&Zval::Str(vs.clone())) as i32,
        b"serialize_precision" => vm.serialize_precision = to_long(&Zval::Str(vs.clone())) as i32,
        b"error_reporting" => {
            vm.error_reporting = to_long(&Zval::Str(vs.clone()));
            vm.ext.ini_error_reporting = Some(vm.error_reporting);
        }
        b"zend.assertions" => {
            let nv = to_long(&Zval::Str(vs.clone()));
            if (vm.assertions == -1) != (nv == -1) {
                vm.warn("zend.assertions may be completely enabled or disabled only in php.ini");
                return Zval::Bool(false);
            }
            vm.assertions = nv;
        }
        b"include_path" => vm.include_path = vs.clone(),
        _ => {}
    }
    vm.ini.insert(ZStr::new(n), vs);
    old
}

fn ini_restore(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let n = vm.zval_to_bytes_silent(&arg(a, 0));
    vm.ini.remove(n.as_slice());
    if n == b"precision" {
        vm.precision = 14;
    }
    if n == b"serialize_precision" {
        vm.serialize_precision = -1;
    }
    Zval::Null
}

fn set_include_path(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let old = vm.include_path.clone();
    vm.include_path = vm.to_zstr(&arg(a, 0)).unwrap_or_default();
    Zval::Str(old)
}

fn get_include_path(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::Str(vm.include_path.clone())
}

fn getcwd(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::Str(vm.cwd.clone())
}

fn chdir(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    use std::os::unix::ffi::OsStrExt;

    let path = vm.zval_to_bytes_silent(&arg(a, 0));
    let path = std::path::Path::new(std::ffi::OsStr::from_bytes(&path));
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::path::PathBuf::from(std::ffi::OsStr::from_bytes(&vm.cwd)).join(path)
    };
    match std::fs::canonicalize(&path) {
        Ok(path) if path.is_dir() => {
            vm.cwd = ZStr::from(path.to_string_lossy().into_owned());
            Zval::Bool(true)
        }
        Ok(_) => chdir_error(vm, libc::ENOTDIR),
        Err(e) => chdir_error(vm, e.raw_os_error().unwrap_or(0)),
    }
}

fn chdir_error(vm: &mut Vm, errno: libc::c_int) -> Zval {
    let msg = unsafe { std::ffi::CStr::from_ptr(libc::strerror(errno)) }.to_string_lossy();
    vm.warn(format!("chdir(): {msg} (errno {errno})"));
    Zval::Bool(false)
}

fn gc_collect_cycles(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::Long(vm.gc_collect_cycles())
}
fn gc_enabled(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::Bool(crate::vm::gc::enabled())
}
fn gc_enable(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    crate::vm::gc::set_enabled(true);
    Zval::Null
}
fn gc_disable(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    crate::vm::gc::set_enabled(false);
    Zval::Null
}
fn gc_mem_caches(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::Long(0)
}
fn gc_status(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let (runs, collected, threshold, roots) = crate::vm::gc::status();
    let mut a = ZArray::new();
    a.set(Key::from("running"), Zval::Bool(crate::vm::gc::active()));
    a.set(Key::from("protected"), Zval::Bool(false));
    a.set(Key::from("full"), Zval::Bool(false));
    a.set(Key::from("runs"), Zval::Long(runs));
    a.set(Key::from("collected"), Zval::Long(collected));
    a.set(Key::from("threshold"), Zval::Long(threshold as i64));
    a.set(Key::from("buffer_size"), Zval::Long(16384));
    a.set(Key::from("roots"), Zval::Long(roots as i64));
    for k in [
        "application_time",
        "collector_time",
        "destructor_time",
        "free_time",
    ] {
        a.set(Key::from(k), Zval::Double(0.0));
    }
    Zval::arr(a)
}

fn memory_get_usage(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::Long(2097152)
}

fn php_sapi_name(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::from("cli")
}

fn phpversion(_vm: &mut Vm, a: &mut [Zval]) -> Zval {
    if has_arg(a, 0) && !arg(a, 0).is_null() {
        return Zval::Bool(false);
    }
    Zval::from(super::constants::PHP_VERSION)
}

fn zend_version(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::from("4.5.0-dev")
}

fn php_uname(_vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let mode = if has_arg(a, 0) {
        _vm.zval_to_bytes_silent(&arg(a, 0))
    } else {
        b"a".to_vec()
    };
    let mut u: libc::utsname = unsafe { std::mem::zeroed() };
    unsafe { libc::uname(&mut u) };
    let f = |x: &[libc::c_char]| {
        unsafe { std::ffi::CStr::from_ptr(x.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    };
    let s = match mode.first() {
        Some(b's') => f(&u.sysname),
        Some(b'n') => f(&u.nodename),
        Some(b'r') => f(&u.release),
        Some(b'v') => f(&u.version),
        Some(b'm') => f(&u.machine),
        _ => format!(
            "{} {} {} {} {}",
            f(&u.sysname),
            f(&u.nodename),
            f(&u.release),
            f(&u.version),
            f(&u.machine)
        ),
    };
    Zval::from(s)
}

fn getenv(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    if !has_arg(a, 0) || arg(a, 0).is_null() {
        let mut out = ZArray::new();
        for (k, v) in std::env::vars() {
            out.set(Key::from(k.as_str()), Zval::from(v));
        }
        return Zval::arr(out);
    }
    let n = vm.zval_to_bytes_silent(&arg(a, 0));
    match std::env::var(String::from_utf8_lossy(&n).as_ref()) {
        Ok(v) => Zval::from(v),
        Err(_) => Zval::Bool(false),
    }
}

fn putenv(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let s = vm.zval_to_bytes_silent(&arg(a, 0));
    let s = String::from_utf8_lossy(&s).into_owned();
    match s.split_once('=') {
        Some((k, v)) => unsafe { std::env::set_var(k, v) },
        None => unsafe { std::env::remove_var(&s) },
    }
    Zval::Bool(true)
}

fn microtime(_vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    if has_arg(a, 0) && crate::vm::ops::truthy(&arg(a, 0)) {
        Zval::Double(d.as_secs_f64())
    } else {
        Zval::str(format!(
            "{:.8} {}",
            d.subsec_micros() as f64 / 1e6,
            d.as_secs()
        ))
    }
}

fn time(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    Zval::Long(d.as_secs() as i64)
}

fn hrtime(_vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    if has_arg(a, 0) && crate::vm::ops::truthy(&arg(a, 0)) {
        return Zval::Long(ts.tv_sec * 1_000_000_000 + ts.tv_nsec);
    }
    Zval::arr(ZArray::from_list(vec![
        Zval::Long(ts.tv_sec),
        Zval::Long(ts.tv_nsec),
    ]))
}

fn usleep(_vm: &mut Vm, a: &mut [Zval]) -> Zval {
    std::thread::sleep(std::time::Duration::from_micros(
        to_long(&arg(a, 0)).max(0) as u64
    ));
    Zval::Null
}

fn sleep(_vm: &mut Vm, a: &mut [Zval]) -> Zval {
    std::thread::sleep(std::time::Duration::from_secs(
        to_long(&arg(a, 0)).max(0) as u64
    ));
    Zval::Long(0)
}

fn set_time_limit(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::Bool(true)
}

fn extension_loaded(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let n = vm.zval_to_bytes_silent(&arg(a, 0)).to_ascii_lowercase();
    Zval::Bool(matches!(
        n.as_slice(),
        b"core"
            | b"standard"
            | b"date"
            | b"pcre"
            | b"spl"
            | b"json"
            | b"reflection"
            | b"random"
            | b"hash"
            | b"curl"
    ))
}

fn get_loaded_extensions(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::arr(
        [
            "Core",
            "date",
            "pcre",
            "random",
            "Reflection",
            "SPL",
            "standard",
            "json",
            "hash",
            "curl",
        ]
        .iter()
        .map(|s| Zval::from(*s))
        .collect(),
    )
}

fn getmypid(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::Long(std::process::id() as i64)
}

fn sys_get_temp_dir(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::from(
        std::env::temp_dir()
            .to_string_lossy()
            .trim_end_matches('/')
            .to_string(),
    )
}

fn noop_true(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::Bool(true)
}
fn noop_false(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::Bool(false)
}
fn noop_null(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::Null
}

fn assert_fn(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let v = arg(a, 0);
    if crate::vm::ops::truthy(&v) {
        return Zval::Bool(true);
    }
    let desc = if has_arg(a, 1) { arg(a, 1) } else { Zval::Null };
    match desc {
        Zval::Obj(o) if o.ce().is_subclass_of_name(b"throwable") => {
            vm.throw(o);
        }
        Zval::Null => {
            vm.throw_error("AssertionError", "assert(false)");
        }
        d => {
            let m = vm.zval_to_bytes_silent(&d);
            vm.throw_error_bytes("AssertionError", &m);
        }
    }
    Zval::Null
}

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("error_reporting", error_reporting),
    ("set_error_handler", set_error_handler),
    ("restore_error_handler", restore_error_handler),
    ("get_error_handler", get_error_handler),
    ("set_exception_handler", set_exception_handler),
    ("restore_exception_handler", restore_exception_handler),
    ("get_exception_handler", get_exception_handler),
    ("trigger_error", trigger_error),
    ("user_error", trigger_error),
    ("error_log", error_log),
    ("error_get_last", error_get_last),
    ("error_clear_last", error_clear_last),
    ("debug_backtrace", debug_backtrace),
    ("debug_print_backtrace", debug_print_backtrace),
    ("register_shutdown_function", register_shutdown_function),
    ("ini_get", ini_get),
    ("ini_set", ini_set),
    ("ini_alter", ini_set),
    ("ini_restore", ini_restore),
    ("set_include_path", set_include_path),
    ("get_include_path", get_include_path),
    ("gc_collect_cycles", gc_collect_cycles),
    ("gc_enabled", gc_enabled),
    ("gc_enable", gc_enable),
    ("gc_disable", gc_disable),
    ("gc_mem_caches", gc_mem_caches),
    ("gc_status", gc_status),
    ("memory_get_usage", memory_get_usage),
    ("memory_get_peak_usage", memory_get_usage),
    ("memory_reset_peak_usage", noop_null),
    ("php_sapi_name", php_sapi_name),
    ("phpversion", phpversion),
    ("zend_version", zend_version),
    ("php_uname", php_uname),
    ("getenv", getenv),
    ("putenv", putenv),
    ("microtime", microtime),
    ("time", time),
    ("hrtime", hrtime),
    ("usleep", usleep),
    ("sleep", sleep),
    ("set_time_limit", set_time_limit),
    ("extension_loaded", extension_loaded),
    ("get_loaded_extensions", get_loaded_extensions),
    ("getmypid", getmypid),
    ("getcwd", getcwd),
    ("chdir", chdir),
    ("sys_get_temp_dir", sys_get_temp_dir),
    ("headers_sent", noop_false),
    ("header", noop_null),
    ("ignore_user_abort", noop_false),
    ("connection_status", noop_false),
    ("ob_implicit_flush_dummy", noop_true),
    ("assert", assert_fn),
];
