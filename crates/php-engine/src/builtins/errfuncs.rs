//! Error handling, backtraces, ini, shutdown, runtime info.

use crate::args::Arguments as CallArgs;
use crate::array::ArrayHandle;

use super::{arg, has_arg};
use crate::array::{ArraySnapshot, Key, ZArray};
use crate::object::ZObj;
use crate::vm::ops::to_long;
use crate::vm::{E, Vm};
use crate::zval::{ZStr, Zval};

/// `ZEND_FUNCTION(exit)`. `die` is the same function.
pub(crate) fn exit_fn(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    if vm.exception.is_some() || vm.bailout || vm.is_exiting() {
        return Zval::Null;
    }
    match arg(a, 0) {
        Zval::Long(status) => vm.exit_status = status as i32,
        Zval::Str(message) => {
            if !message.is_empty() {
                vm.echo_bytes(&message);
            }
        }
        _ => return Zval::Null,
    }
    vm.throw_unwind_exit();
    Zval::Null
}

fn error_reporting(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let old = vm.error_reporting;
    if has_arg(a, 0) && !arg(a, 0).is_null() {
        vm.error_reporting = to_long(&arg(a, 0));
        vm.ext.ini_error_reporting = Some(vm.error_reporting);
    }
    Zval::Long(old)
}

fn set_error_handler(vm: &mut Vm, a: &mut CallArgs) -> Zval {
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

fn restore_error_handler(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    vm.error_handlers.pop();
    Zval::Bool(true)
}

fn get_error_handler(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    vm.error_handlers
        .last()
        .map(|(handler, _)| handler.clone())
        .unwrap_or(Zval::Null)
}

fn set_exception_handler(vm: &mut Vm, a: &mut CallArgs) -> Zval {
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
    // the current handler is returned and saved on the stack either way
    let old = vm.exception_handler.clone();
    vm.exception_handlers.push(old.clone());
    vm.exception_handler = if cb.is_null() { Zval::Undef } else { cb };
    if old.is_undef() { Zval::Null } else { old }
}

fn restore_exception_handler(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    vm.exception_handler = vm.exception_handlers.pop().unwrap_or(Zval::Undef);
    Zval::Bool(true)
}

fn get_exception_handler(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    match &vm.exception_handler {
        Zval::Undef => Zval::Null,
        h => h.clone(),
    }
}

fn trigger_error(vm: &mut Vm, a: &mut CallArgs) -> Zval {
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

fn error_log(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let m = match arg(a, 0) {
        Zval::Str(s) => s,
        _ => ZStr::empty(),
    };
    match to_long(&arg(a, 1)) {
        // _php_error_log_ex case 4: straight to the SAPI, no prefix
        4 => {
            let mut line = m.to_vec();
            line.push(b'\n');
            crate::vm::output::stderr_write(&line);
        }
        // case 3: append to the named file, no prefix
        3 => {
            let path = vm.zval_to_bytes_silent(&arg(a, 2));
            // the plain-files opener refuses an out-of-basedir target, and the
            // failed open is reported by php_stream_open_wrapper (basic_functions.c:1412)
            if super::fs::check_open_basedir(vm, &path) {
                vm.warn(format!(
                    "error_log({}): Failed to open stream: {}",
                    String::from_utf8_lossy(&path),
                    super::streams::os_error_text(libc::EPERM)
                ));
                return Zval::Bool(false);
            }
            let mut f = match std::fs::OpenOptions::new().create(true).append(true).open(
                std::path::Path::new(&String::from_utf8_lossy(&path).into_owned()),
            ) {
                Ok(f) => f,
                Err(_) => return Zval::Bool(false),
            };
            use std::io::Write;
            if f.write_all(&m).is_err() {
                return Zval::Bool(false);
            }
        }
        // case 2: no TCP logging in this build
        2 => {
            vm.value_error("TCP/IP option is not available for error logging");
            return Zval::Bool(false);
        }
        // case 1 (mail) has no implementation; the default goes to the log
        _ => {
            if vm.sapi_name == "fpm-fcgi" {
                // `sapi_cgi_log_message` (cgi_main.c:756) hands the message to
                // `zlog_msg(ZLOG_NOTICE, "PHP message: ", ...)`: the external
                // logger forwards the bare `PHP message: ...` text to
                // FCGI_STDERR, and the child's own log line (with the level
                // prefix) is what the master's pipe reader logs.
                // `sapi_cgi_log_message` hands the raw message to
                // `zlog_msg(ZLOG_NOTICE, "PHP message: ", message)`, whose
                // external logger call forwards `PHP message: <message>` (the
                // buffer is MAX_BUF_LENGTH, so a long message is cut and
                // ends in "..."); the child's own log line, with the level
                // prefix, is what the master's pipe reader logs.
                if let Some(pipe) = &vm.fpm_pipe {
                    let mut ext = b"PHP message: ".to_vec();
                    ext.extend_from_slice(&m);
                    if ext.len() >= 2048 {
                        ext.truncate(2048 - 3);
                        ext.extend_from_slice(b"...");
                    }
                    ext.push(b'\n');
                    fpm_pipe_external(pipe, &ext);
                    let mut child = b"NOTICE: ".to_vec();
                    child.extend_from_slice(&ext);
                    fpm_pipe_stderr(pipe, &child);
                }
            } else {
                vm.log_err(&m)
            }
        }
    }
    Zval::Bool(true)
}

fn error_get_last(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    match &vm.last_error {
        Some((t, m, f, l)) => {
            let mut a = ZArray::new();
            a.set(Key::from("type"), Zval::Long(*t));
            a.set(Key::from("message"), Zval::from(m.as_str()));
            a.set(Key::from("file"), Zval::Str(f.clone()));
            a.set(Key::from("line"), Zval::Long(*l as i64));
            if let Some(t) = &vm.last_fatal_trace {
                a.set(Key::from("trace"), Zval::arr(t.clone()));
            }
            Zval::arr(a)
        }
        None => Zval::Null,
    }
}

fn error_clear_last(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    vm.last_error = None;
    Zval::Null
}

fn debug_backtrace(vm: &mut Vm, a: &mut CallArgs) -> Zval {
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
        let entries: ArraySnapshot<Zval> =
            bt.map_entry_prefix_owned(limit as usize, |_, value| value.clone());
        bt = ZArray::from_owned_list(entries);
    }
    Zval::arr(bt)
}

fn debug_print_backtrace(vm: &mut Vm, a: &mut CallArgs) -> Zval {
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
        let entries: ArraySnapshot<Zval> =
            bt.map_entry_prefix_owned(limit as usize, |_, value| value.clone());
        bt = ZArray::from_owned_list(entries);
    }
    let s = crate::vm::errors::trace_to_bytes(vm, &bt);
    // drop the trailing "{main}" line like debug_print_backtrace does
    let mut s = s;
    if let Some(p) = s.windows(6).rposition(|w| w == b"{main}") {
        // "#N {main}" is not printed
        let start = s[..p].iter().rposition(|&c| c == b'#').unwrap_or(p);
        s.truncate(start);
    }
    vm.echo_bytes(&s);
    Zval::Null
}

fn register_shutdown_function(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    // The callback is not a GC root in php (`gc_status()['roots']` stays 0).
    // A cloned argument dropped with the frame would be, and that black root
    // reorders cycle collection (`destructors_005`).
    let cb = if a.get(0).is_some_and(|value| value.is_ref()) {
        arg(a, 0)
    } else {
        a.take(0).unwrap_or(Zval::Null)
    };
    if !vm.is_callable_ex(&cb, None, true) {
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
    // "F" caches the FCC while this frame is active. Besides resolving
    // self/parent/static, this preserves the current object for a callable
    // such as "Test::method" after its registering frame has gone away.
    let fi = vm.caller_frame_idx();
    let Some(call) = vm.callable_to_call(fi, &cb, false) else {
        return Zval::Null;
    };
    if vm.exception.is_some() {
        return Zval::Null;
    }
    let rest = crate::value_buffer::ValueBuffer::from_values(a.slice(1..).to_values());
    // the call keeps the callable, and the argument is consumed (Z_PARAM_FUNC):
    // releasing it here must not buffer the closure as a GC root
    let borrowed = match (&cb, &call.closure) {
        (Zval::Obj(o), Some(c)) => ZObj::ptr_eq(c, o),
        _ => false,
    };
    vm.shutdown_functions.push((call, rest));
    if borrowed && let Zval::Obj(o) = cb {
        o.drop_borrow();
    }
    Zval::Null
}

/// `get_cfg_var()` (ext/standard/basic_functions.c:1307): reads the startup
/// configuration hash, not the live ini directives, so `ini_set` is invisible.
fn register_tick_function(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let cb = arg(a, 0);
    let rest: Vec<Zval> = a.slice(1..).to_vec();
    vm.tick_functions.push((cb, rest, false));
    Zval::Bool(true)
}

fn unregister_tick_function(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let cb = arg(a, 0);
    // zend_fcc_equals: same function (or same object + method)
    let key = crate::vm::calls::callable_name(&cb);
    if let Some(i) = vm
        .tick_functions
        .iter()
        .position(|(c, _, _)| crate::vm::calls::callable_name(c) == key)
    {
        if vm.tick_functions[i].2 {
            vm.throw_error(
                "Error",
                "Registered tick function cannot be unregistered while it is being executed",
            );
            return Zval::Null;
        }
        vm.tick_functions.remove(i);
    }
    Zval::Null
}

/// `get_cfg_var()` (ext/standard/basic_functions.c:1307): reads the startup
/// configuration hash, not the live ini directives, so `ini_set` is invisible.
fn get_cfg_var(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let n = vm.zval_to_bytes_silent(&arg(a, 0));
    match vm.cfg.get(n.as_slice()) {
        Some(v) => v.clone(),
        None => Zval::Bool(false),
    }
}

fn ini_get(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let n = vm.zval_to_bytes_silent(&arg(a, 0));
    if !vm.extension_registry().ini_available(&n) {
        return Zval::Bool(false);
    }
    if let Some(definition) = vm.extension_registry().ini_definition(&n)
        && !vm.native_ini.masters.contains_key(definition.name)
    {
        return Zval::Bool(false);
    }
    if let Some(v) = vm.ini.get(n.as_slice()) {
        return Zval::Str(v.clone());
    }
    if let Some(definition) = vm.extension_registry().ini_definition(&n) {
        return Zval::Str(
            definition
                .default
                .map(ZStr::from_slice)
                .unwrap_or_else(ZStr::empty),
        );
    }
    match ini_default(&n) {
        Some(v) => Zval::from(v),
        None => Zval::Bool(false),
    }
}

/// The module a directive belongs to, for `ini_get_all($extension)`.
/// shortcut: only the modules we implement, and every directive is
/// PHP_INI_ALL (access 7); upgrade when a test checks another module's list
/// or a PHP_INI_SYSTEM directive's access.
/// Every directive name we know, from the defaults table plus the live ini.
fn ini_names(vm: &Vm) -> Vec<Vec<u8>> {
    let mut names: Vec<Vec<u8>> = INI_DEFAULTS
        .iter()
        .map(|(n, _)| n.as_bytes().to_vec())
        .collect();
    for k in vm.ini.keys() {
        let k = k.as_bytes().to_vec();
        if !names.contains(&k) {
            names.push(k);
        }
    }
    // ext/session and ext/exif register their own tables
    let extra = crate::builtins::session::ini_names().chain(crate::builtins::exif::ini_names());
    #[cfg(feature = "ext-intl")]
    let extra = extra.chain(crate::builtins::intl::common::ini_names());
    let extra: Vec<Vec<u8>> = extra
        .map(|n| n.as_bytes().to_vec())
        .filter(|n| !names.contains(n))
        .collect();
    names.extend(extra);
    for module in vm.extension_registry().definitions() {
        for ini in module.ini {
            if vm.native_ini.masters.contains_key(ini.name)
                && !names
                    .iter()
                    .any(|name| name.as_slice() == ini.name.as_bytes())
            {
                names.push(ini.name.as_bytes().to_vec());
            }
        }
    }
    names
}

/// `ini_get_all()` (basic_functions.c:1914).
fn ini_get_all(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let ext = a
        .first()
        .filter(|v| !v.deref().is_null())
        .map(|v| vm.zval_to_bytes_silent(&v.deref()));
    let details = !has_arg(a, 1) || crate::vm::ops::truthy(&arg(a, 1).deref());
    let mut out = ZArray::new();
    let module = match ext {
        None => None,
        Some(e) => {
            let name = String::from_utf8_lossy(&e).to_ascii_lowercase();
            let recognized = vm.extension_registry().find(&e).is_some();
            if !recognized {
                vm.warn(format!(
                    "ini_get_all(): Extension \"{}\" cannot be found",
                    String::from_utf8_lossy(&e)
                ));
                return Zval::Bool(false);
            }
            Some(name)
        }
    };
    let mut names = ini_names(vm);
    names.sort();
    for n in names {
        if !vm.extension_registry().ini_available(&n) {
            continue;
        }
        if let Some(m) = &module {
            let owner = vm.extension_registry().ini_module(&n).unwrap_or("standard");
            if owner.to_ascii_lowercase() != *m {
                continue;
            }
        }
        if let Some(definition) = vm.extension_registry().ini_definition(&n) {
            let local = vm.ini.get(n.as_slice()).cloned();
            let master = vm
                .native_ini
                .masters
                .get(definition.name)
                .cloned()
                .flatten();
            let value = local.map(Zval::Str).unwrap_or(Zval::Null);
            let value = if details {
                let mut entry = ZArray::new();
                entry.set(
                    Key::from("global_value"),
                    master.map(Zval::Str).unwrap_or(Zval::Null),
                );
                entry.set(Key::from("local_value"), value);
                entry.set(
                    Key::from("access"),
                    Zval::Long(definition.access.bits() as i64),
                );
                Zval::arr(entry)
            } else {
                value
            };
            out.set(Key::Str(ZStr::from_slice(&n)), value);
            continue;
        }
        // These directives are declared with a NULL default, although
        // ini_get() presents that default as an empty string.
        let auto_script = is_auto_script_ini(&n);
        let null_default = auto_script || n.as_slice() == b"sqlite3.extension_dir";
        let value = match vm.ini.get(n.as_slice()) {
            Some(v) => Some(v.clone()),
            None if null_default => None,
            None => ini_default(&n).map(ZStr::from),
        };
        let val = match &value {
            Some(v) => Zval::Str(v.clone()),
            None => Zval::Null,
        };
        if details {
            let mut o = ZArray::new();
            // global_value is `orig_value`: the startup configuration hash
            // (what -d/php.ini set); ini_set only moves local_value
            let global = match vm.cfg.get(n.as_slice()) {
                Some(Zval::Str(s)) => Zval::Str(s.clone()),
                Some(Zval::Long(l)) => Zval::from(l.to_string()),
                Some(Zval::Bool(b)) => Zval::from(if *b { "1" } else { "" }),
                _ if auto_script => Zval::Null,
                _ if null_default => val.clone(),
                _ => match ini_default(&n) {
                    Some(d) => Zval::from(d),
                    None => val.clone(),
                },
            };
            o.set(Key::from("global_value"), global);
            o.set(Key::from("local_value"), val);
            let access = if is_core_perdir_ini(&n) {
                6 // PHP_INI_PERDIR | PHP_INI_SYSTEM
            } else if n.starts_with(b"session.") {
                crate::builtins::session::ini_access(&n)
            } else if matches!(n.as_slice(), b"sqlite3.defensive" | b"tidy.clean_output") {
                1 // PHP_INI_USER
            } else if matches!(
                n.as_slice(),
                b"phar.cache_list" | b"tidy.default_config" | b"sqlite3.extension_dir"
            ) || n.as_slice() == b"hard_timeout"
                || n.as_slice() == b"ldap.max_links"
                || matches!(n.as_slice(), b"ffi.enable" | b"ffi.preload")
                || pgsql_system_ini(&n)
                || odbc_system_ini(&n)
            {
                4 // PHP_INI_SYSTEM
            } else {
                7
            };
            o.set(Key::from("access"), Zval::Long(access));
            out.set(Key::from_bytes(&n), Zval::arr(o));
        } else {
            out.set(Key::from_bytes(&n), val);
        }
    }
    Zval::arr(out)
}

/// The `(name, default)` pairs of `ini_default`, for `ini_get_all`'s list.
static INI_DEFAULTS: &[(&str, &str)] = &[
    ("display_errors", "1"),
    ("display_startup_errors", "1"),
    ("log_errors", "0"),
    ("error_reporting", ""),
    ("html_errors", "0"),
    ("highlight.string", "#DD0000"),
    ("highlight.comment", "#FF8000"),
    ("highlight.keyword", "#007700"),
    ("highlight.default", "#0000BB"),
    ("highlight.html", "#000000"),
    ("precision", "14"),
    ("serialize_precision", "-1"),
    ("unserialize_max_depth", "4096"),
    ("unserialize_callback_func", ""),
    ("memory_hard_limit_percent", ""),
    ("memory_limit", "128M"),
    ("sys_temp_dir", ""),
    ("max_memory_limit", "-1"),
    ("fiber.stack_size", ""),
    ("zend.assertions", "1"),
    ("assert.active", "1"),
    ("assert.bail", "0"),
    ("assert.callback", ""),
    ("assert.exception", "1"),
    ("assert.warning", "1"),
    ("mail.add_x_header", "0"),
    ("mail.cr_lf_mode", "crlf"),
    ("mail.force_extra_parameters", ""),
    ("mail.log", ""),
    ("mail.mixed_lf_and_crlf", "0"),
    ("sendmail_from", ""),
    ("sendmail_path", "/usr/sbin/sendmail -t -i"),
    ("max_execution_time", "0"),
    ("hard_timeout", "2"),
    ("default_charset", "UTF-8"),
    // DEFAULT_INCLUDE_PATH of the pinned reference (--without-pear).
    ("include_path", ".:"),
    #[cfg(feature = "ext-tidy")]
    ("tidy.default_config", ""),
    #[cfg(feature = "ext-tidy")]
    ("tidy.clean_output", "0"),
    // the reference build's extension_dir (PHP_EXTENSION_DIR)
    ("extension_dir", super::build_identity::PHP_EXTENSION_DIR),
    ("enable_dl", "1"),
    ("date.timezone", "UTC"),
    ("date.default_latitude", "31.7667"),
    ("date.default_longitude", "35.2333"),
    ("date.sunset_zenith", "90.833333"),
    ("date.sunrise_zenith", "90.833333"),
    ("short_open_tag", "1"),
    ("output_buffering", "0"),
    ("implicit_flush", "1"),
    ("error_log", ""),
    ("arg_separator.output", "&"),
    ("url_rewriter.tags", "form="),
    ("url_rewriter.hosts", ""),
    ("session.trans_sid_tags", "a=href,area=href,frame=src,form="),
    ("session.trans_sid_hosts", ""),
    ("session.use_only_cookies", "1"),
    ("session.use_cookies", "1"),
    ("session.use_strict_mode", "0"),
    ("session.use_trans_sid", "0"),
    ("zend.exception_ignore_args", "0"),
    ("fatal_error_backtraces", "1"),
    ("zend.exception_string_param_max_len", "15"),
    ("auto_detect_line_endings", "0"),
    ("default_socket_timeout", "60"),
    ("pcre.backtrack_limit", "1000000"),
    ("pcre.recursion_limit", "100000"),
    #[cfg(not(target_os = "wasi"))]
    ("pcre.jit", "1"),
    #[cfg(target_os = "wasi")]
    ("pcre.jit", "0"),
    ("session.save_handler", "files"),
    ("allow_url_fopen", "1"),
    ("zlib.output_compression", "0"),
    ("zlib.output_compression_level", "-1"),
    ("zlib.output_handler", ""),
    ("syslog.filter", "no-ctrl"),
    ("syslog.ident", "php"),
    ("syslog.facility", "LOG_USER"),
    ("user_agent", ""),
    ("from", ""),
    ("open_basedir", ""),
    ("disable_functions", ""),
    ("max_input_time", "-1"),
    // main.c:842 registers "0"; the CLI still fills $_SERVER['argv'] from
    // SG(request_info).argc, so only the query-string path depends on it
    ("register_argc_argv", "0"),
    ("ignore_repeated_errors", "0"),
    ("ignore_repeated_source", "0"),
    ("track_errors", "0"),
    ("xmlrpc_errors", "0"),
    ("docref_root", ""),
    ("docref_ext", ""),
    ("error_prepend_string", ""),
    ("error_append_string", ""),
    ("auto_prepend_file", ""),
    ("cli.pager", ""),
    ("cli.prompt", "\\b \\> "),
    ("auto_append_file", ""),
    ("iconv.input_encoding", ""),
    ("iconv.output_encoding", ""),
    ("iconv.internal_encoding", ""),
    ("mbstring.language", "neutral"),
    ("mbstring.internal_encoding", ""),
    ("mbstring.detect_order", ""),
    ("mbstring.encoding_translation", "0"),
    ("mbstring.http_input", ""),
    ("mbstring.http_output", ""),
    // mbstring.c registers NULL. The handler still substitutes '?' when
    // the value is absent; only ini_get / phpinfo see the empty string.
    ("mbstring.substitute_character", ""),
    ("mbstring.strict_detection", "0"),
    (
        "mbstring.http_output_conv_mimetypes",
        "^(text/|application/xhtml\\+xml)",
    ),
    ("zend.max_allowed_stack_size", "0"),
    ("zend.reserved_stack_size", "0"),
    ("fiber.stack_size", ""),
    ("mbstring.regex_stack_limit", "100000"),
    ("mbstring.regex_retry_limit", "1000000"),
    ("zend.enable_gc", "1"),
    ("internal_encoding", ""),
    ("input_encoding", ""),
    ("output_encoding", ""),
    ("variables_order", "EGPCS"),
    ("opcache.enable", "1"),
    ("opcache.enable_cli", "0"),
    ("opcache.jit", "disable"),
    ("filter.default", "unsafe_raw"),
    ("filter.default_flags", ""),
    ("bcmath.scale", "0"),
    ("sqlite3.defensive", "1"),
    ("sqlite3.extension_dir", ""),
    // ext/pgsql (ext/pgsql/pgsql.c:489)
    // ext/odbc (php_odbc.c PHP_INI_BEGIN)
    ("odbc.allow_persistent", "1"),
    ("odbc.check_persistent", "1"),
    ("odbc.max_persistent", "-1"),
    ("odbc.max_links", "-1"),
    ("odbc.defaultlrl", "4096"),
    ("odbc.defaultbinmode", "1"),
    ("odbc.default_cursortype", "3"),
    ("pgsql.allow_persistent", "1"),
    ("pgsql.auto_reset_persistent", "0"),
    ("pgsql.ignore_notice", "0"),
    ("pgsql.log_notice", "0"),
    ("pgsql.max_links", "-1"),
    ("pgsql.max_persistent", "-1"),
    // ext/mysqli (mysqli.c's PHP_INI_BEGIN)
    ("mysqli.max_links", "-1"),
    ("mysqli.max_persistent", "-1"),
    ("mysqli.allow_persistent", "1"),
    ("mysqli.rollback_on_cached_plink", "0"),
    ("mysqli.default_host", ""),
    ("mysqli.default_user", ""),
    ("mysqli.default_pw", ""),
    ("mysqli.default_port", "3306"),
    ("mysqli.default_socket", "/tmp/mysql.sock"),
    ("mysqli.allow_local_infile", "0"),
    ("mysqli.local_infile_directory", ""),
    ("dba.default_handler", "flatfile"),
    // ext/phar's three directives (phar.c:185)
    ("phar.readonly", "1"),
    ("phar.require_hash", "1"),
    ("phar.cache_list", ""),
    // mysqlnd's statistics switches (both off unless enabled) and the two
    // directives the mysqli tests set with `-d`. An unregistered name is
    // dropped, so `net_read_timeout` never reached the socket and a configured
    // SHA-256 key was invisible.
    ("mysqlnd.collect_statistics", "0"),
    ("mysqlnd.collect_memory_statistics", "0"),
    ("mysqlnd.net_read_timeout", "86400"),
    ("mysqlnd.sha256_server_public_key", ""),
    ("ldap.max_links", "-1"),
    ("ffi.enable", "preload"),
    ("ffi.preload", ""),
];

pub(crate) fn odbc_system_ini(name: &[u8]) -> bool {
    matches!(
        name,
        b"odbc.allow_persistent"
            | b"odbc.check_persistent"
            | b"odbc.max_persistent"
            | b"odbc.max_links"
    )
}

pub(crate) fn pgsql_system_ini(name: &[u8]) -> bool {
    matches!(
        name,
        b"pgsql.allow_persistent"
            | b"pgsql.max_persistent"
            | b"pgsql.max_links"
            | b"pgsql.auto_reset_persistent"
    )
}

pub fn ini_default(n: &[u8]) -> Option<&'static str> {
    let hit = INI_DEFAULTS
        .iter()
        .find(|(k, _)| k.as_bytes() == n)
        .map(|(_, v)| *v);
    // session's own table holds the directives this one only lists a few of
    let hit = hit
        .or_else(|| crate::builtins::session::ini_default(n))
        .or_else(|| crate::builtins::exif::ini_default(n));
    #[cfg(feature = "ext-intl")]
    let hit = hit.or_else(|| crate::builtins::intl::common::ini_default(n));
    hit.or_else(|| crate::builtins::phpinfo::ini_extra_default(n))
}

fn is_auto_script_ini(name: &[u8]) -> bool {
    matches!(name, b"auto_prepend_file" | b"auto_append_file")
}

fn is_core_perdir_ini(name: &[u8]) -> bool {
    is_auto_script_ini(name) || name == b"max_input_time"
}

/// C `atoi`: what `get_int_val` applies to a string operand.
pub(crate) fn ini_atoi(s: &[u8]) -> i64 {
    let mut i = 0;
    while i < s.len() && matches!(s[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
        i += 1;
    }
    let neg = match s.get(i) {
        Some(b'-') => {
            i += 1;
            true
        }
        Some(b'+') => {
            i += 1;
            false
        }
        _ => false,
    };
    let mut v: i64 = 0;
    while i < s.len() && s[i].is_ascii_digit() {
        v = v.saturating_mul(10).saturating_add((s[i] - b'0') as i64);
        i += 1;
    }
    if neg { -v } else { v }
}

/// `zend_ini_get_constant`: a known constant is replaced by its string value,
/// anything else (`FOO`, `E_ALL.foo`, a name with ':') stays literal.
fn ini_constant(vm: &mut Vm, w: &[u8]) -> Vec<u8> {
    // shortcut: every constant is visible here; Zend has only Zend's and
    // main's at this point (ext/standard's SORT_ASC is not yet defined)
    if !w.contains(&b':')
        && let Some(c) = vm.lookup_constant(w, true)
    {
        return vm.zval_to_bytes_silent(&c);
    }
    w.to_vec()
}

/// Zend's startup INI value scanner (`zend_ini_scanner.l` ST_VALUE) followed
/// by the value grammar: string pieces concatenate, `|`, `&`, `^` (left fold)
/// and `~`, `!` combine them as C `int`s.
pub fn ini_eval(vm: &mut Vm, v: &[u8]) -> Vec<u8> {
    // BOOL_TRUE/BOOL_FALSE/NULL_NULL are only valid as the whole value, and
    // only unquoted (a quoted `"true"` is a plain TC_QUOTED_STRING)
    if !matches!(v.trim_ascii_start().first(), Some(b'"' | b'\'')) {
        let whole = v.trim_ascii().to_ascii_lowercase();
        match whole.as_slice() {
            b"true" | b"on" | b"yes" => return b"1".to_vec(),
            b"false" | b"off" | b"no" | b"none" | b"null" => return Vec::new(),
            _ => {}
        }
    }
    // ST_VALUE's comment rule eats a ';' outside quotes and the rest of the line
    let v = {
        let (mut q, mut cut) = (None::<u8>, v.len());
        for (i, &c) in v.iter().enumerate() {
            match (q, c) {
                (None, b'"' | b'\'') => q = Some(c),
                (Some(q0), c0) if c0 == q0 => q = None,
                (None, b';') => {
                    cut = i;
                    break;
                }
                _ => {}
            }
        }
        // the `[ \t]*` before the comment belongs to it
        v[..cut].trim_ascii_end()
    };
    enum T {
        Op(u8),
        Text(Vec<u8>),
    }
    fn push(toks: &mut Vec<T>, b: &[u8]) {
        match toks.last_mut() {
            Some(T::Text(t)) => t.extend_from_slice(b),
            _ => toks.push(T::Text(b.to_vec())),
        }
    }
    // VALUE_CHARS: everything but these is one raw piece
    let value_char = |c: u8| {
        !matches!(
            c,
            b'$' | b'='
                | b' '
                | b'\t'
                | b'\n'
                | b'\r'
                | b';'
                | b'&'
                | b'|'
                | b'^'
                | b'~'
                | b'('
                | b')'
                | b'!'
                | b'"'
                | b'\''
                | 0
        )
    };
    let mut toks: Vec<T> = Vec::new();
    let mut i = 0;
    while i < v.len() {
        let c = v[i];
        if matches!(c, b'|' | b'&' | b'^' | b'~' | b'!' | b'(' | b')') {
            toks.push(T::Op(c));
            i += 1;
            continue;
        }
        if matches!(c, b' ' | b'\t') {
            let s = i;
            while i < v.len() && matches!(v[i], b' ' | b'\t') {
                i += 1;
            }
            // the scanner's `{OPERATORS}{TABS_AND_SPACES}*` rule swallows the
            // spaces after an operator, so they never become an operand
            if matches!(toks.last(), Some(T::Op(_))) {
                continue;
            }
            push(&mut toks, &v[s..i]);
            continue;
        }
        if c == b'"' {
            // TC_QUOTED_STRING: only \" \\ \$ lose the backslash
            let mut s = Vec::new();
            i += 1;
            while i < v.len() && v[i] != b'"' {
                if v[i] == b'\\' && i + 1 < v.len() && matches!(v[i + 1], b'"' | b'\\' | b'$') {
                    i += 1;
                }
                s.push(v[i]);
                i += 1;
            }
            i += 1;
            push(&mut toks, &s);
            continue;
        }
        if c == b'\'' {
            let s = i + 1;
            let mut e = s;
            while e < v.len() && v[e] != b'\'' {
                e += 1;
            }
            push(&mut toks, &v[s..e]);
            i = if e < v.len() { e + 1 } else { e };
            continue;
        }
        // longest match of CONSTANT / NUMBER / VALUE_CHARS+
        let mut run = i;
        while run < v.len() && value_char(v[run]) {
            run += 1;
        }
        let mut con = i;
        if v[con].is_ascii_alphabetic() || v[con] == b'_' {
            con += 1;
            while con < v.len() && (v[con].is_ascii_alphanumeric() || v[con] == b'_') {
                con += 1;
            }
        }
        if con > i && con == run {
            let w = ini_constant(vm, &v[i..con]);
            push(&mut toks, &w);
            i = con;
        } else if run > i {
            push(&mut toks, &v[i..run]);
            i = run;
        } else {
            push(&mut toks, &v[i..i + 1]);
            i += 1;
        }
    }
    if !toks.iter().any(|t| matches!(t, T::Op(_))) {
        let mut out = Vec::new();
        for t in &toks {
            if let T::Text(s) = t {
                out.extend_from_slice(s);
            }
        }
        return out;
    }
    // unary binds tighter, binary operators share one level and fold left
    fn unary(t: &[T], i: &mut usize) -> i32 {
        match t.get(*i) {
            Some(T::Op(b'~')) => {
                *i += 1;
                !unary(t, i)
            }
            Some(T::Op(b'!')) => {
                *i += 1;
                (unary(t, i) == 0) as i32
            }
            Some(T::Op(b'(')) => {
                *i += 1;
                let v = binary(t, i);
                if matches!(t.get(*i), Some(T::Op(b')'))) {
                    *i += 1;
                }
                v
            }
            Some(T::Text(s)) => {
                *i += 1;
                ini_atoi(s) as i32
            }
            _ => 0,
        }
    }
    fn binary(t: &[T], i: &mut usize) -> i32 {
        let mut acc = unary(t, i);
        while let Some(T::Op(op @ (b'|' | b'&' | b'^'))) = t.get(*i) {
            let op = *op;
            *i += 1;
            let rhs = unary(t, i);
            acc = match op {
                b'|' => acc | rhs,
                b'&' => acc & rhs,
                _ => acc ^ rhs,
            };
        }
        acc
    }
    let mut i = 0;
    format!("{}", binary(&toks, &mut i)).into_bytes()
}

/// `zend_ini_parse_quantity` (signed): the digits are parsed with C `strtoul`
/// semantics for the detected base, then scaled by a trailing K/M/G suffix.
/// Returns the value and Zend's diagnostic, if any.
pub fn parse_quantity(v: &[u8]) -> (i64, Option<String>) {
    let mut start = 0;
    while start < v.len() && v[start].is_ascii_whitespace() {
        start += 1;
    }
    let mut end = v.len();
    while end > start && v[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    let esc = String::from_utf8_lossy(v);
    let invalid = |msg: &str| Some(msg.replace("{}", &esc));
    let s = &v[start..end];
    if s.is_empty() {
        return (0, None);
    }
    let no_digits = || {
        invalid(
            "Invalid quantity \"{}\": no valid leading digits, interpreting as \"0\" for backwards compatibility",
        )
    };
    let no_prefix_digits = || {
        invalid(
            "Invalid quantity \"{}\": no digits after base prefix, interpreting as \"0\" for backwards compatibility",
        )
    };
    let mut i = 0;
    let neg = match s[0] {
        b'+' => {
            i = 1;
            false
        }
        b'-' => {
            i = 1;
            true
        }
        _ => false,
    };
    if i >= s.len() || !s[i].is_ascii_digit() {
        return (0, no_digits());
    }
    // ZEND_STRTOUL is called with base 0, so a leading zero means octal
    let mut base = if s[i] == b'0' { 8 } else { 10 };
    if s[i] == b'0' && !s.get(i + 1).is_some_and(|c| c.is_ascii_digit()) {
        if i + 1 == s.len() {
            return (0, None);
        }
        let mut prefixed = false;
        match s[i + 1] {
            b'g' | b'G' | b'm' | b'M' | b'k' | b'K' => {}
            b'x' | b'X' => {
                base = 16;
                prefixed = true;
            }
            b'o' | b'O' => {
                base = 8;
                prefixed = true;
            }
            b'b' | b'B' => {
                base = 2;
                prefixed = true;
            }
            c => {
                return (
                    0,
                    invalid(&format!(
                        "Invalid prefix \"0{}\", interpreting as \"0\" for backwards compatibility",
                        c as char
                    )),
                );
            }
        }
        if prefixed {
            i += 2;
            if i >= s.len() || !(s[i] as char).is_digit(base) {
                return (0, no_prefix_digits());
            }
        }
    }
    // digits
    let digits_start = i;
    let mut val: u64 = 0;
    let mut overflow = false;
    while i < s.len() {
        let Some(d) = (s[i] as char).to_digit(base) else {
            break;
        };
        match val
            .checked_mul(base as u64)
            .and_then(|x| x.checked_add(d as u64))
        {
            Some(x) => val = x,
            None => overflow = true,
        }
        i += 1;
    }
    let digits_end = i;
    if digits_end == digits_start {
        return (0, no_digits());
    }
    let out_of_range = |r: i64| {
        (
            r,
            invalid(
                "Invalid quantity \"{}\": value is out of range, using overflow result for backwards compatibility",
            ),
        )
    };
    // ZEND_INI_PARSE_QUANTITY_SIGNED
    let signed = if neg && val == i64::MAX as u64 + 1 {
        i64::MIN
    } else if val > i64::MAX as u64 {
        overflow = true;
        0
    } else if neg {
        -(val as i64)
    } else {
        val as i64
    };
    if overflow {
        return out_of_range(signed);
    }
    let mut rest = digits_end;
    while rest < s.len() && s[rest].is_ascii_whitespace() {
        rest += 1;
    }
    if rest == s.len() {
        return (signed, None);
    }
    let factor: i64 = match s[s.len() - 1] {
        b'g' | b'G' => 1 << 30,
        b'm' | b'M' => 1 << 20,
        b'k' | b'K' => 1 << 10,
        c => {
            let interpreted = String::from_utf8_lossy(&v[..start + rest]);
            return (
                signed,
                invalid(&format!(
                    "Invalid quantity \"{{}}\": unknown multiplier \"{}\", interpreting as \"{}\" for backwards compatibility",
                    c as char, interpreted
                )),
            );
        }
    };
    let scaled = signed
        .checked_mul(factor)
        .filter(|_| signed <= i64::MAX / factor && signed >= i64::MIN / factor);
    let Some(r) = scaled else {
        return out_of_range(signed.wrapping_mul(factor));
    };
    if digits_end != s.len() - 1 {
        let interpreted = String::from_utf8_lossy(&v[..start + rest]);
        let chr = s[s.len() - 1] as char;
        return (
            r,
            invalid(&format!(
                "Invalid quantity \"{{}}\", interpreting as \"{interpreted}{chr}\" for backwards compatibility"
            )),
        );
    }
    (r, None)
}

fn ini_parse_quantity(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let v = vm.zval_to_bytes_silent(&arg(a, 0));
    let (n, err) = parse_quantity(&v);
    if let Some(e) = err {
        vm.warn(e);
    }
    Zval::Long(n)
}

/// `-d name=value` on the command line (INI_SYSTEM changes allowed).
/// `name[offset]` as `-d` splits it (the ini scanner's `TC_OFFSET`).
fn split_offset(name: &str) -> Option<(&str, &str)> {
    let open = name.find('[')?;
    let rest = &name[open + 1..];
    let close = rest.find(']')?;
    Some((&name[..open], &rest[..close]))
}

pub fn startup_ini(vm: &mut Vm, name: &str, value: &str) {
    let name = name.trim();
    let value = startup_value(vm, value);
    startup_ini_parsed(vm, name, &value);
}

/// Evaluate a command-line INI value with php_ini_builder_define's quoting.
pub fn startup_value(vm: &mut Vm, value: &str) -> String {
    // php_ini_builder_define: a value that does not start with an alnum or a
    // quote is written quoted, so the ini scanner never evaluates operators
    // in it (`-d arg_separator.input=&`).
    let literal = !matches!(value.as_bytes().first(),
        None | Some(b'"' | b'\'') | Some(b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z'));
    // `-d "name = value"`: the ini scanner trims around the key but keeps the
    // leading whitespace of the value (only the trailing run is dropped)
    let value = value.trim_end();
    // A value the builder quotes never reaches ST_VALUE's operators and keeps
    // its own quotes; everything else goes through the ini scanner.

    if literal {
        value.to_string()
    } else {
        String::from_utf8_lossy(&ini_eval(vm, value.as_bytes())).into_owned()
    }
}

/// Apply a value already evaluated by the INI scanner (configuration files).
pub fn startup_ini_parsed(vm: &mut Vm, name: &str, value: &str) {
    // Startup parser directives are module loading events, not INI entries.
    if name.eq_ignore_ascii_case("extension") || name.eq_ignore_ascii_case("zend_extension") {
        return;
    }

    // `php_ini_parser_cb` stores every directive in the configuration hash;
    // `name[offset]=value` (ZEND_INI_PARSER_POP_ENTRY) builds an array under
    // the bare name instead, and `ini_get` never sees it
    if let Some((bare, off)) = split_offset(name) {
        let _key = Key::from_bytes(bare.as_bytes());
        let mut a = match vm.cfg.get(bare.as_bytes()) {
            Some(Zval::Arr(rc)) => (**rc).clone(),
            _ => ZArray::new(),
        };
        if off.is_empty() {
            a.push(Zval::from(value));
        } else {
            a.set(Key::from_bytes(off.as_bytes()), Zval::from(value));
        }
        vm.cfg.insert(ZStr::from(bare), Zval::arr(a));
        return;
    }
    vm.cfg.insert(ZStr::from(name), Zval::from(value));
    match name {
        "zend.assertions" => {
            vm.assertions = value.trim().parse().unwrap_or(1);
            vm.ini.insert(ZStr::from(name), ZStr::from(value));
        }
        "zend.enable_gc" => {
            crate::vm::gc::set_enabled(!matches!(value.trim(), "0" | "" | "off" | "Off" | "false"));
            vm.ini.insert(ZStr::from(name), ZStr::from(value));
        }
        // zend_disable_functions: PHP_INI_SYSTEM, so only -d reaches it
        "disable_functions" => {
            for f in value.split([',', ' ']).filter(|f| !f.is_empty()) {
                let lc = f.to_ascii_lowercase();
                if matches!(lc.as_str(), "exit" | "die" | "clone") {
                    vm.error_at(
                        crate::vm::E::WARNING,
                        &format!("Cannot disable function {f}()"),
                        ZStr::from("Unknown"),
                        0,
                    );
                    continue;
                }
                std::rc::Rc::make_mut(&mut vm.builtin_fns).remove(lc.as_bytes());
            }
            vm.ini.insert(ZStr::from(name), ZStr::from(value));
        }
        _ => {
            let mut a = CallArgs::from([Zval::from(name), Zval::from(value)]);
            let rejected = matches!(ini_set_impl(vm, &mut a, true), Zval::Bool(false));
            if !rejected
                && !vm.ini.contains_key(name.as_bytes())
                && vm
                    .extension_registry()
                    .ini_definition(name.as_bytes())
                    .is_none()
            {
                vm.ini.insert(ZStr::from(name), ZStr::from(value));
            }
            // main.c:2396: a set allow_url_include is deprecated
            if name == "allow_url_include" && ini_on_value_pub(value) {
                vm.error_at(
                    crate::vm::E::DEPRECATED,
                    "Directive 'allow_url_include' is deprecated",
                    ZStr::from("Unknown"),
                    0,
                );
            }
            // OnUpdateReportMemleaks (main.c:691) reports at startup, so its
            // message carries php_error_docref's "PHP Startup" prefix
            if name == "report_memleaks" && !ini_on_value_pub(value) {
                vm.error_at(
                    crate::vm::E::DEPRECATED,
                    "PHP Startup: Directive 'report_memleaks' is deprecated",
                    ZStr::from("Unknown"),
                    0,
                );
            }
        }
    }
}

/// `mbstring_internal_encoding_changed_hook`, run by mbstring's MINIT: an
/// unset mbstring.internal_encoding re-reads `internal_encoding` /
/// `default_charset`, and the http output encoding is re-derived.
pub fn startup_ini_finish(vm: &mut Vm) {
    // `zend_multibyte_set_functions`: mbstring becomes the multibyte provider
    // and re-parses zend.script_encoding, so an unknown name warns
    let multibyte = vm.ini.get(b"zend.multibyte".as_slice()).is_some_and(|v| {
        !matches!(v.as_bytes(), b"" | b"0") && !v.as_bytes().eq_ignore_ascii_case(b"off")
    });
    if multibyte
        && let Some(v) = vm
            .ini
            .get(b"zend.script_encoding".as_slice())
            .filter(|v| !v.is_empty())
    {
        let list = v.as_bytes().to_vec();
        for entry in list.split(|&b| b == b',') {
            let name = entry.trim_ascii();
            if name.eq_ignore_ascii_case(b"auto")
                || crate::builtins::mbstring::lookup(name).is_some()
            {
                continue;
            }
            vm.error_at(
                crate::vm::E::WARNING,
                &format!(
                    "PHP Startup: INI setting contains invalid encoding \"{}\"",
                    String::from_utf8_lossy(name)
                ),
                ZStr::from("Unknown"),
                0,
            );
            break;
        }
    }
    let unset = |vm: &Vm, k: &[u8]| vm.ini.get(k).is_none_or(|v| v.is_empty());
    // REGISTER_INI_ENTRIES runs each handler once with its default (NULL),
    // which re-reads the core encoding settings, and mbstring's MINIT then
    // calls the changed hook, which does it again
    for _ in 0..2 {
        if unset(vm, b"mbstring.internal_encoding") {
            let name = crate::builtins::mbstring::internal_encoding_name(vm).to_vec();
            crate::builtins::mbstring::set_internal_encoding(vm, &name, true);
        }
        if unset(vm, b"mbstring.http_input") {
            crate::builtins::mbstring::startup_http_input(vm);
        }
    }
    if !vm.ext.mb_http_output_set {
        vm.ext.mb_http_output = crate::builtins::mbstring::http_output_encoding(vm);
    }
    // main.c:2451: after module startup, a still-configured removed directive
    // is a startup fatal (the script never runs)
    let configured = |vm: &Vm, name: &str| {
        vm.cfg
            .get(name.as_bytes())
            .map(crate::vm::ops::to_long)
            .is_some_and(|v| v != 0)
    };
    for name in [
        "allow_call_time_pass_reference",
        "asp_tags",
        "define_syslog_variables",
        "highlight.bg",
        "magic_quotes_gpc",
        "magic_quotes_runtime",
        "magic_quotes_sybase",
        "register_globals",
        "register_long_arrays",
        "safe_mode",
        "safe_mode_gid",
        "safe_mode_include_dir",
        "safe_mode_exec_dir",
        "safe_mode_allowed_env_vars",
        "safe_mode_protected_env_vars",
        "zend.ze1_compatibility_mode",
        "track_errors",
        "disable_classes",
    ] {
        if configured(vm, name) {
            vm.error_at(
                crate::vm::E::CORE_ERROR,
                &format!("Directive '{name}' is no longer available in PHP"),
                ZStr::from("Unknown"),
                0,
            );
            // main.c's zend_try catches this startup bailout: module startup
            // fails, the CLI exits 1 and the script never runs.
            vm.exit_status = 1;
            vm.bailout = true;
            vm.exiting = true;
            return;
        }
    }
}

/// C `strtol(s, NULL, 0)`, for INI handlers that parse codepoints
fn ini_strtol(s: &str) -> Option<i64> {
    let t = s.trim_start();
    let (neg, t) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let (radix, digits) = if t.starts_with("0x") || t.starts_with("0X") {
        (16, &t[2..])
    } else if t.starts_with('0') && t.len() > 1 {
        (8, &t[1..])
    } else {
        (10, t)
    };
    let end = digits
        .find(|c: char| !c.is_digit(radix as u32))
        .unwrap_or(digits.len());
    let end = digits[..end].trim_end_matches('\0').len();
    if end == 0 {
        return Some(0);
    }
    let v = i64::from_str_radix(&digits[..end], radix as u32).ok()?;
    Some(if neg { -v } else { v })
}

pub fn ini_on_value_pub(v: &str) -> bool {
    !matches!(
        v,
        "" | "0" | "off" | "Off" | "false" | "no" | "None" | "none"
    )
}

fn ini_set(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    // Z_PARAM_ZVAL + `Z_TYPE_P(new_value) > IS_STRING` (basic_functions.c:1996):
    // its own check, so the message has no ", X given" suffix
    if matches!(arg(a, 1), Zval::Arr(_) | Zval::Obj(_) | Zval::Resource(_)) {
        vm.arg_type_error(2, "must be of type string|int|float|bool|null");
        return Zval::Null;
    }
    if matches!(arg(a, 0), Zval::Str(name) if is_core_perdir_ini(name.as_bytes())) {
        return Zval::Bool(false);
    }
    ini_set_impl(vm, a, false)
}

/// PHP's boolean INI values. Empty and the usual off tokens leave collection
/// disabled, matching `mysqlnd.collect_statistics=0`.
#[cfg(any(feature = "ext-mysqli", feature = "ext-pdo-mysql"))]
fn mysqlnd_stats_on(value: &[u8]) -> bool {
    !matches!(
        value.to_ascii_lowercase().as_slice(),
        b"" | b"0" | b"off" | b"false" | b"no"
    )
}

pub(crate) fn ini_set_impl(vm: &mut Vm, a: &mut CallArgs, startup: bool) -> Zval {
    let n = vm.zval_to_bytes_silent(&arg(a, 0));
    if !vm.extension_registry().ini_available(&n) {
        return Zval::Bool(false);
    }
    // `fpm_php_apply_defines_ex(..., ZEND_INI_SYSTEM)` locked the directive:
    // a `.user.ini` (PHP_INI_PERDIR) or ini_set cannot change it.
    if !startup && vm.ini_system.contains(n.to_ascii_lowercase().as_slice()) {
        return Zval::Bool(false);
    }
    let v = arg(a, 1);
    let vs = match &v {
        Zval::Null => ZStr::empty(),
        Zval::Bool(b) => ZStr::from(if *b { "1" } else { "" }),
        other => vm.to_zstr(other).unwrap_or_default(),
    };
    if let Some(definition) = vm.extension_registry().ini_definition(&n) {
        if !vm.native_ini.masters.contains_key(definition.name)
            || (!startup && !definition.access.user())
        {
            return Zval::Bool(false);
        }
        let old = vm
            .ini
            .get(n.as_slice())
            .cloned()
            .unwrap_or_else(ZStr::empty);
        let stage = if startup {
            crate::extension::IniStage::Startup
        } else {
            crate::extension::IniStage::Runtime
        };
        return if crate::extension::declarations::modify_ini(vm, definition, Some(vs), stage) {
            Zval::Str(old)
        } else {
            Zval::Bool(false)
        };
    }
    let old = match vm.ini.get(n.as_slice()) {
        Some(o) => Zval::Str(o.clone()),
        None => match ini_default(&n) {
            Some(d) => Zval::from(d),
            None => return Zval::Bool(false),
        },
    };
    // PHP_INI_PERDIR: zend_alter_ini_entry_ex refuses PHP_INI_USER first
    if !startup && crate::builtins::session::is_perdir(&n) {
        return Zval::Bool(false);
    }
    // PHP_INI_SYSTEM: only the ini file / -d at startup may set it
    if !startup
        && (pgsql_system_ini(&n)
            || odbc_system_ini(&n)
            || matches!(n.as_slice(), b"ffi.enable" | b"ffi.preload"))
    {
        return Zval::Bool(false);
    }
    // ext/session's handlers run before the value is stored and may refuse it
    if crate::builtins::session::is_session_ini(&n)
        && n.as_slice() != b"session.trans_sid_tags"
        && n.as_slice() != b"session.trans_sid_hosts"
    {
        // a rejected value is not stored; at startup the handler has already
        // put the directive's default back (zend_register_ini_entries_ex)
        if !crate::builtins::session::ini_handler(vm, &n, vs.as_bytes(), startup) {
            return Zval::Bool(false);
        }
    }
    if n.starts_with(b"opcache.")
        && !crate::builtins::opcache::ini_handler(vm, &n, vs.as_bytes(), startup)
    {
        return Zval::Bool(false);
    }
    // OnUpdateErrorLog/OnUpdateMailLog (main.c:721): the runtime handler
    // checks open_basedir and refuses the value; error_log exempts "syslog"
    let log_ini = match n.as_slice() {
        b"error_log" => vs.as_bytes() != b"syslog",
        b"mail.log" => true,
        _ => false,
    };
    if log_ini
        && !startup
        && !vs.is_empty()
        && crate::builtins::fs::check_open_basedir(vm, vs.as_bytes())
    {
        return Zval::Bool(false);
    }
    #[cfg(not(target_os = "wasi"))]
    if n.as_slice() == b"dba.default_handler"
        && !crate::builtins::dba::set_default_handler(vm, vs.as_bytes())
    {
        return Zval::Bool(false);
    }
    // ext/exif's OnUpdateEncode/OnUpdateDecode reject an unusable encoding
    if n.starts_with(b"exif.") && !crate::builtins::exif::ini_handler(vm, &n, vs.as_bytes()) {
        return Zval::Bool(false);
    }
    // ext/intl's OnUpdateStringUnempty refuses an empty default locale
    #[cfg(feature = "ext-intl")]
    if n.starts_with(b"intl.")
        && !crate::builtins::intl::common::ini_handler(vm, &n, vs.as_bytes(), startup)
    {
        return Zval::Bool(false);
    }
    // OnUpdateStrNotEmpty (main.c): an empty arg separator is refused and the
    // previous value stays
    if matches!(
        n.as_slice(),
        b"arg_separator.output" | b"arg_separator.input"
    ) && vs.is_empty()
    {
        return Zval::Bool(false);
    }
    match n.as_slice() {
        // OnUpdateSessionTags/OnUpdateSessionHosts (url_scanner_ex.re:102-161):
        // ext/standard's, so the session state checks do not apply
        b"session.trans_sid_tags" => {
            if !vs
                .as_bytes()
                .starts_with(b"a=href,area=href,frame=src,form=")
            {
                ini_deprecated_name(
                    vm,
                    startup,
                    "Usage of session.trans_sid_tags INI setting is deprecated",
                );
            }
        }
        b"session.trans_sid_hosts" => {
            if !vs.is_empty() {
                ini_deprecated_name(
                    vm,
                    startup,
                    "Usage of session.trans_sid_hosts INI setting is deprecated",
                );
            }
        }
        // OnSetExceptionStringParamMaxLen (zend.c:175): only 0..=1000000 is
        // accepted, and the value is what trace arguments truncate at
        b"zend.exception_string_param_max_len" => {
            let i = ini_atoi(vs.as_bytes());
            if !(0..=1000000).contains(&i) {
                return Zval::Bool(false);
            }
            vm.exception_param_max_len = i;
        }
        // OnUpdateAutoDetectLineEndings (file.c:144): a truthy value is
        // deprecated
        b"auto_detect_line_endings" => {
            if ini_on_value_pub(&String::from_utf8_lossy(vs.as_bytes())) {
                if startup {
                    vm.error_at(
                        crate::vm::E::DEPRECATED,
                        "auto_detect_line_endings is deprecated",
                        ZStr::from("Unknown"),
                        0,
                    );
                } else {
                    vm.deprecated("auto_detect_line_endings is deprecated");
                }
            }
        }
        // OnUpdate_date_timezone: an invalid id is rejected with a warning
        b"date.timezone" => {
            let prev = String::from_utf8_lossy(&vm.ext.date_timezone).into_owned();
            if !crate::builtins::datetime::tz_valid(vs.as_bytes()) {
                let msg = format!(
                    "Invalid date.timezone value '{}', using '{prev}' instead",
                    vs.to_string_lossy()
                );
                if vm.ini_docref_shutdown {
                    vm.error_at(
                        crate::vm::E::WARNING,
                        &format!("PHP Request Shutdown: {msg}"),
                        ZStr::from("Unknown"),
                        0,
                    );
                } else if startup {
                    vm.error_at(
                        crate::vm::E::WARNING,
                        &format!("PHP Startup: {msg}"),
                        ZStr::from("Unknown"),
                        0,
                    );
                } else {
                    let fname = vm.current_function_name();
                    vm.warn(format!("{fname}(): {msg}"));
                }
                // the directive keeps its previous value
                vm.ini.insert(ZStr::new(n), ZStr::from(prev));
                return Zval::Bool(false);
            }
            vm.ext.date_timezone = vs.to_vec();
        }
        // OnUpdateMaxAllowedStackSize / OnUpdateReservedStackSize: they only
        // move the limit `zend_call_stack_overflowed` compares against
        b"zend.max_allowed_stack_size" => {
            // ZEND_INI_SYSTEM: only -d / the ini file may change it
            if !startup {
                return Zval::Bool(false);
            }
            let (size, _) = parse_quantity(vs.as_bytes());
            if size < -1 {
                vm.warn(format!(
                    "Invalid \"zend.max_allowed_stack_size\" setting. Value must be >= -1, but got {size}"
                ));
                return Zval::Bool(false);
            }
            vm.stack_limit = crate::vm::stack_limit(size);
        }
        b"zend.reserved_stack_size" => {
            if !startup {
                return Zval::Bool(false);
            }
            let (size, _) = parse_quantity(vs.as_bytes());
            if size != 0 && size < 32 * 1024 {
                vm.warn(format!(
                    "Invalid \"zend.reserved_stack_size\" setting. Value must be >= {}, but got {size}",
                    32 * 1024
                ));
                return Zval::Bool(false);
            }
            crate::vm::set_reserved_stack(size.max(0) as usize);
            vm.stack_limit = crate::vm::stack_limit(crate::vm::max_allowed_stack());
        }
        // OnUpdateFiberStackSize (zend.c:238): a negative quantity warns and is
        // refused, so the entry keeps its old value; 0 (or "no value") is
        // applied as-is and is below the stack minimum, failing start()
        b"fiber.stack_size" => {
            let (size, warn) = parse_quantity(vs.as_bytes());
            if let Some(w) = warn {
                vm.warn(format!("Invalid \"fiber.stack_size\" setting. {w}"));
            }
            if size < 0 {
                vm.warn("fiber.stack_size must be a positive number");
                // keep the previous value (startup's fallback stores the raw text)
                if let Zval::Str(o) = &old {
                    vm.ini.insert(ZStr::new(n.clone()), o.clone());
                }
                return Zval::Bool(false);
            }
            vm.ext.fiber_stack_size = Some(size as usize);
        }
        b"precision" => {
            let i = to_long(&Zval::Str(vs.clone()));
            // OnSetPrecision (main.c): below -1 is FAILURE and the previous
            // value stays, so php_admin_value[precision]=-2 does not lock it.
            if i < -1 {
                return Zval::Bool(false);
            }
            vm.precision = i as i32;
        }
        // OnUpdateTimeout (main.c:491): a runtime change re-arms from now, so
        // set_time_limit() resets the clock and 0 stops it; the startup stage
        // only records the value the request arms at its start
        b"max_execution_time" => {
            vm.timer.on_update_soft(ini_atoi(vs.as_bytes()), !startup);
        }
        // OnUpdateLong with PHP_INI_SYSTEM: only -d and the ini file reach it
        b"hard_timeout" => {
            if !startup {
                return Zval::Bool(false);
            }
            let (nv, warn) = parse_quantity(vs.as_bytes());
            if let Some(w) = warn {
                vm.warn(format!("Invalid \"hard_timeout\" setting. {w}"));
            }
            vm.timer.set_hard(nv);
        }
        // OnUpdateBaseDir (fopen_wrappers.c:74): at runtime a change may only
        // tighten what is already allowed. The entry keeps the value the ini
        // scanner saw (ini_get reports it verbatim) while the checks run
        // against the expanded form, which `open_basedir_expanded` holds.
        b"open_basedir" => {
            if startup {
                vm.open_basedir_expanded = None;
            } else {
                if vs.is_empty() {
                    return Zval::Bool(false);
                }
                let mut resolved: Vec<Vec<u8>> = Vec::new();
                for part in vs.as_bytes().split(|&c| c == b':') {
                    let Some(r) = crate::builtins::fs::expand_filepath(vm, part, None) else {
                        return Zval::Bool(false);
                    };
                    if crate::builtins::fs::check_open_basedir_ex(vm, &r, false) {
                        return Zval::Bool(false);
                    }
                    resolved.push(r);
                }
                vm.open_basedir_expanded = Some(ZStr::new(resolved.join(&b':')));
            }
        }
        // OnUpdateGCEnabled (zend.c:122): zend_ini_parse_bool, so "off" and
        // "false" are also off
        b"zend.enable_gc" => {
            let s = String::from_utf8_lossy(vs.as_bytes()).to_ascii_lowercase();
            let on = matches!(s.as_str(), "true" | "yes" | "on")
                || crate::builtins::ini::atoi(vs.as_bytes()) != 0;
            crate::vm::gc::set_enabled(on);
        }
        // OnUpdateScale (bcmath.c): zend_ini_parse_quantity_warn, 0..=INT_MAX
        b"bcmath.scale" => {
            let (nv, warn) = parse_quantity(vs.as_bytes());
            if let Some(w) = warn {
                vm.warn(format!("Invalid \"bcmath.scale\" setting. {w}"));
            }
            if !(0..=i32::MAX as i64).contains(&nv) {
                // keep the entry so startup_ini's fallback does not store it
                if let Zval::Str(o) = &old {
                    vm.ini.insert(ZStr::new(n.clone()), o.clone());
                }
                return Zval::Bool(false);
            }
        }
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
        #[cfg(feature = "ext-tidy")]
        b"tidy.default_config" if !startup => return Zval::Bool(false),
        #[cfg(feature = "ext-tidy")]
        b"tidy.clean_output" if !super::tidy::clean_output_setting(vm, &vs, !startup) => {
            return Zval::Bool(false);
        }
        // OnUpdate_zlib_output_compression (zlib.c:1271): Off/On, else a
        // quantity; it may not coexist with output_handler, and at runtime
        // it fails once the headers are out
        #[cfg(feature = "ext-zlib")]
        b"zlib.output_compression" => {
            let lower = vs.to_string_lossy().to_ascii_lowercase();
            let int_value = if lower == "off" {
                0
            } else if lower == "on" {
                1
            } else {
                parse_quantity(vs.as_bytes()).0
            };
            let handler_set = vm
                .ini
                .get(b"output_handler".as_slice())
                .is_some_and(|v| !v.is_empty());
            if handler_set && int_value != 0 {
                vm.error_at(
                    crate::vm::E::CORE_ERROR,
                    "Cannot use both zlib.output_compression and output_handler together!!",
                    ZStr::from("Unknown"),
                    0,
                );
                return Zval::Bool(false);
            }
            if !startup && vm.headers_sent {
                vm.warn("ini_set(): Cannot change zlib.output_compression - headers already sent");
                return Zval::Bool(false);
            }
            vm.ext.output_compression_default = int_value;
            vm.ext.output_compression = int_value;
            if !startup && int_value != 0 {
                let started = vm
                    .ob
                    .iter()
                    .any(|b| b.name.as_bytes() == b"zlib output compression");
                if !started {
                    crate::builtins::zlib_ob::start_at_runtime(vm);
                }
            }
        }
        // OnUpdate_zlib_output_handler: a runtime change after the headers
        // went out is refused
        #[cfg(feature = "ext-zlib")]
        b"zlib.output_handler" => {
            if !startup && vm.headers_sent {
                vm.warn("ini_set(): Cannot change zlib.output_handler - headers already sent");
                return Zval::Bool(false);
            }
            vm.ext.zlib_output_handler = vs.clone();
        }
        // OnUpdate_mbstring_internal_encoding: deprecated, and an unknown
        // name falls back to UTF-8 with a startup warning
        b"mbstring.internal_encoding" => {
            vm.ext.mb_internal = None;
            // the handler runs during module startup, which prefixes
            // "PHP Startup: " to the message; at runtime php_verror adds
            // the calling function instead. php deprecates even an empty
            // value at runtime (`new_value` is non-NULL).
            if startup {
                if !vs.is_empty() {
                    vm.error_at(
                        crate::vm::E::DEPRECATED,
                        "PHP Startup: Use of mbstring.internal_encoding is deprecated",
                        ZStr::from("Unknown"),
                        0,
                    );
                }
            } else {
                vm.deprecated(format!(
                    "{}(): Use of mbstring.internal_encoding is deprecated",
                    vm.current_function_name()
                ));
            }
            let name = if vs.is_empty() {
                crate::builtins::mbstring::internal_encoding_name(vm).to_vec()
            } else {
                vs.to_vec()
            };
            crate::builtins::mbstring::set_internal_encoding(vm, &name, startup);
        }
        // OnUpdate_mbstring_detect_order only fills the next request's list
        // (`detect_order_list`), so the running one is unaffected; a bad value
        // warns and fails
        b"mbstring.detect_order" => {
            if !vs.is_empty() {
                match crate::builtins::mbstring::ini_encoding_list(vm, vs.as_bytes(), startup) {
                    // at startup the list is also the one RINIT copies into
                    // current_detect_order_list; at runtime only the next
                    // request's list changes
                    Some(l) if startup => vm.ext.mb_detect_order = Some(l),
                    Some(_) => {}
                    None => return Zval::Bool(false),
                }
            }
        }
        // OnUpdate_mbstring_http_input: deprecated, then a list of encodings
        b"mbstring.http_input" => {
            ini_deprecated(vm, startup, "mbstring.http_input");
            if vs.is_empty() {
                vm.ext.mb_http_input = None;
            } else if let Some(e) = crate::builtins::mbstring::ini_encoding(vs.as_bytes()) {
                vm.ext.mb_http_input =
                    Some(e.map_or_else(|| vec![ZStr::from("pass")], |n| vec![n]));
            } else {
                match crate::builtins::mbstring::ini_encoding_list(vm, vs.as_bytes(), startup) {
                    Some(l) => {
                        vm.ext.mb_http_input = Some(l.iter().map(|e| ZStr::from(e.name)).collect())
                    }
                    None => return Zval::Bool(false),
                }
            }
        }
        // OnUpdate_mbstring_http_output: deprecated; empty falls back to
        // php_get_output_encoding(), anything else is set explicitly
        b"mbstring.http_output" => {
            ini_deprecated(vm, startup, "mbstring.http_output");
            if vs.is_empty() {
                vm.ext.mb_http_output_set = false;
                vm.ext.mb_http_output = crate::builtins::mbstring::http_output_encoding(vm);
            } else {
                match crate::builtins::mbstring::ini_encoding(vs.as_bytes()) {
                    Some(e) => {
                        vm.ext.mb_http_output_set = true;
                        vm.ext.mb_http_output = e;
                    }
                    None => return Zval::Bool(false),
                }
            }
        }
        // OnUpdate_mbstring_encoding_translation
        b"mbstring.encoding_translation" => {
            vm.ext.mb_encoding_translation = ini_on_value_pub(&vs.to_string_lossy());
        }
        b"mbstring.language" => {
            match crate::builtins::mbstring::language_name(vs.as_bytes()) {
                Some(n) => {
                    vm.ext.mb_language = Some(n);
                    vm.ini.insert(ZStr::from("mbstring.language"), vs.clone());
                }
                None => {
                    // the handler sets the language to neutral and fails
                    vm.ext.mb_language = None;
                    if !startup {
                        return Zval::Bool(false);
                    }
                }
            }
        }
        b"mbstring.substitute_character" => {
            let v = vs.to_ascii_lowercase();
            vm.ext.mb_substitute = match v.as_bytes() {
                b"none" => -1,
                b"long" => -2,
                b"entity" => -3,
                b"" => 63,
                _ => {
                    // the INI handler uses strtol with base 0
                    let c = ini_strtol(&vs.to_string_lossy())
                        .unwrap_or_else(|| to_long(&Zval::Str(vs.clone())));
                    vm.ext.mb_subst_char = c as u32;
                    c
                }
            };
        }
        // UpdateDefaultFilter / OnUpdateFlags: PHP_INI_SYSTEM|PERDIR, and a
        // filter other than the default is deprecated
        b"filter.default" => {
            if !startup {
                return Zval::Bool(false);
            }
            let id = super::filter::FILTER_LIST
                .iter()
                .find(|(n, _)| n.as_bytes().eq_ignore_ascii_case(vs.as_bytes()))
                .map_or(0x0204, |(_, id)| *id);
            if id != 0x0204 {
                vm.error_at(
                    crate::vm::E::DEPRECATED,
                    "The filter.default ini setting is deprecated",
                    ZStr::from("Unknown"),
                    0,
                );
            }
        }
        b"filter.default_flags" => {
            if !startup {
                return Zval::Bool(false);
            }
        }
        // OnChangeMaxMemoryLimit: PHP_INI_SYSTEM, and it resets memory_limit
        b"max_memory_limit" => {
            if !startup {
                return Zval::Bool(false);
            }
            let s = vs.clone();
            vm.ini.insert(ZStr::from("memory_limit"), s);
        }
        b"memory_limit" => {
            // OnChangeMemoryLimit: values above max_memory_limit fall back to
            // it; both sides are size_t, so -1 means "unlimited"
            let max = vm
                .ini
                .get(b"max_memory_limit".as_slice())
                .map(|v| parse_quantity(v.as_bytes()).0)
                .unwrap_or(-1) as u64;
            let (v, _) = parse_quantity(vs.as_bytes());
            if v as u64 > max {
                if v != -1 {
                    vm.warn(format!(
                        "Failed to set memory_limit to {v} bytes. Setting to max_memory_limit instead (currently: {max} bytes)"
                    ));
                }
                if let Some(m) = vm.ini.get(b"max_memory_limit".as_slice()).cloned() {
                    vm.ini.insert(ZStr::new(n), m);
                    return old;
                }
            }
            // zend_set_memory_limit: lowering below the live heap warns and
            // fails (the caller then keeps the old value)
            let want = if v < 0 { usize::MAX } else { v as usize };
            if !crate::mem::set_limit(want) {
                vm.warn(format!(
                    "Failed to set memory limit to {v} bytes (Current memory usage is {} bytes)",
                    crate::mem::real_usage_now()
                ));
                // keep the entry so `startup_ini`'s fallback does not store it
                if let Zval::Str(o) = &old {
                    vm.ini.insert(ZStr::new(n), o.clone());
                }
                return Zval::Bool(false);
            }
        }
        // OnUpdateActiveBool / OnUpdateBailBool / OnUpdateWarningBool /
        // OnUpdateMailCrLfMode (main.c:752): PHP_INI_SYSTEM|PERDIR, so only
        // the ini file and -d reach it; another value is refused
        b"mail.cr_lf_mode" => {
            if !startup {
                return Zval::Bool(false);
            }
            if !vs.is_empty() && !matches!(vs.as_bytes(), b"crlf" | b"lf" | b"mixed" | b"os") {
                vm.warn(format!(
                    "Invalid value \"{}\" for mail.cr_lf_mode. Must be one of: \"crlf\", \"lf\", \"mixed\", \"os\"",
                    vs.to_string_lossy()
                ));
                return Zval::Bool(false);
            }
        }
        // OnUpdateExceptionBool (assert.c): the deprecated value is the
        // non-default one, and assert_options() passes its own stage so only
        // the ini entry reports
        b"assert.active" | b"assert.bail" | b"assert.warning" | b"assert.exception" => {
            let idx = match n.as_slice() {
                b"assert.active" => 0,
                b"assert.bail" => 1,
                b"assert.warning" => 2,
                _ => 3,
            };
            let on = ini_parse_bool(vs.as_bytes());
            vm.ext.assert_flags[idx] = on;
            if on == (idx == 1) && vm.ext.assert_no_deprecate == 0 {
                ini_deprecated_name(
                    vm,
                    startup,
                    &format!("{} INI setting is deprecated", String::from_utf8_lossy(&n)),
                );
            }
        }
        // phar_ini_modify_handler: turning phar.readonly / phar.require_hash
        // off at runtime is refused when it was on at startup; readonly also
        // updates every open non-data archive's write bit
        b"phar.readonly" | b"phar.require_hash" => {
            if !crate::builtins::phar::ini_handler(vm, &n, ini_parse_bool(vs.as_bytes()), startup) {
                return Zval::Bool(false);
            }
        }
        // OnChangeCallback: the old zval is dropped first, so only a non-empty
        // new value reports; the string is kept as the callback
        b"assert.callback" => {
            if !vs.is_empty() {
                ini_deprecated_name(vm, startup, "assert.callback INI setting is deprecated");
            }
            vm.ext.assert_callback = if vs.is_empty() {
                None
            } else {
                Some(Zval::Str(vs.clone()))
            };
        }
        _ => {}
    }
    // zend_alter_ini_entry_ex remembers the value an entry had before its first
    // runtime change, so zend_ini_deactivate can re-run the handler with it
    // (zend_ini.c:391); only the trans-sid handlers report anything there
    if !startup
        && matches!(
            n.as_slice(),
            b"session.trans_sid_tags" | b"session.trans_sid_hosts"
        )
        && !vm
            .ext
            .ini_modified_runtime
            .iter()
            .any(|(m, _)| m.as_bytes() == n.as_slice())
    {
        let orig = old.as_zstr().cloned().unwrap_or_else(ZStr::empty);
        vm.ext
            .ini_modified_runtime
            .push((ZStr::new(n.clone()), orig));
    }
    vm.ini.insert(ZStr::new(n.clone()), vs.clone());
    // `mysqlnd.collect_statistics` gates the thread-local counters. The value
    // is applied here because both `-d` and `ini_set` come through this path.
    #[cfg(any(feature = "ext-mysqli", feature = "ext-pdo-mysql"))]
    if n.as_slice() == b"mysqlnd.collect_statistics" {
        crate::builtins::mysqli::set_stats_enabled(mysqlnd_stats_on(vs.as_bytes()));
    }
    // the mbstring hook re-derives its encodings and warns when unknown; at
    // startup `startup_ini_finish` already runs it for the whole set
    if !startup
        && matches!(
            n.as_slice(),
            b"internal_encoding" | b"input_encoding" | b"output_encoding" | b"default_charset"
        )
    {
        crate::builtins::mbstring::encoding_changed(vm, false);
    }
    mb_encoding_changed_hook(vm, &n);
    old
}

/// The `E_DEPRECATED` an mbstring http INI handler raises: prefixed at
/// startup, attributed to `ini_set()` at runtime.
fn ini_deprecated(vm: &mut Vm, startup: bool, name: &str) {
    if startup {
        vm.error_at(
            crate::vm::E::DEPRECATED,
            &format!("PHP Startup: Use of {name} is deprecated"),
            ZStr::from("Unknown"),
            0,
        );
    } else {
        vm.deprecated(format!(
            "{}(): Use of {name} is deprecated",
            vm.current_function_name()
        ));
    }
}

/// A docref'd `E_DEPRECATED` whose text is already complete.
fn ini_deprecated_name(vm: &mut Vm, startup: bool, msg: &str) {
    if startup {
        vm.error_at(
            crate::vm::E::DEPRECATED,
            &format!("PHP Startup: {msg}"),
            ZStr::from("Unknown"),
            0,
        );
    } else {
        vm.deprecated(format!("{}(): {msg}", vm.current_function_name()));
    }
}

/// `zend_ini_deactivate` (zend_ini.c:130): every directive a runtime ini_set
/// changed has its handler re-run with the value it had before the change.
/// shortcut: only the two trans-sid handlers, the only ones that report at
/// deactivate time, are replayed; upgrade if another handler gains a warning
pub(crate) fn ini_deactivate(vm: &mut Vm) {
    vm.native_ini.closed = true;
    for name in std::mem::take(&mut vm.native_ini.modified) {
        if let Some(definition) = vm.extension_registry().ini_definition(name.as_bytes()) {
            let master = vm.native_ini.masters.get(name).cloned().flatten();
            crate::extension::declarations::modify_ini(
                vm,
                definition,
                master,
                crate::extension::IniStage::Shutdown,
            );
        }
    }
    for (name, orig) in std::mem::take(&mut vm.ext.ini_modified_runtime) {
        let msg = match name.as_bytes() {
            b"session.trans_sid_hosts" if !orig.is_empty() => {
                "Usage of session.trans_sid_hosts INI setting is deprecated"
            }
            b"session.trans_sid_tags"
                if !orig
                    .as_bytes()
                    .starts_with(b"a=href,area=href,frame=src,form=") =>
            {
                "Usage of session.trans_sid_tags INI setting is deprecated"
            }
            _ => continue,
        };
        vm.error_at(
            crate::vm::E::DEPRECATED,
            &format!("PHP Request Shutdown: {msg}"),
            ZStr::from("Unknown"),
            0,
        );
    }
}

/// `mbstring_internal_encoding_changed_hook`: output_encoding drives the
/// http output encoding until mbstring.http_output is set explicitly.
fn mb_encoding_changed_hook(vm: &mut Vm, n: &[u8]) {
    if matches!(
        n,
        b"output_encoding" | b"internal_encoding" | b"default_charset"
    ) && !vm.ext.mb_http_output_set
    {
        vm.ext.mb_http_output = crate::builtins::mbstring::http_output_encoding(vm);
    }
}

fn ini_restore(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let n = vm.zval_to_bytes_silent(&arg(a, 0));
    if !vm.extension_registry().ini_available(&n) || is_core_perdir_ini(&n) {
        return Zval::Null;
    }
    if let Some(definition) = vm.extension_registry().ini_definition(&n) {
        if definition.access.user() && vm.native_ini.modified.contains(&definition.name) {
            let master = vm
                .native_ini
                .masters
                .get(definition.name)
                .cloned()
                .flatten();
            crate::extension::declarations::modify_ini(
                vm,
                definition,
                master,
                crate::extension::IniStage::Restore,
            );
        }
        return Zval::Null;
    }
    let prev = vm.ini.remove(n.as_slice());
    // zend_restore_ini_entry puts the startup value back — what `-d` and the
    // ini file set (`PG(configuration_hash)`) — and a directive nothing
    // configured reverts to its built-in default. The handler then runs with
    // that value (zend_restore_ini_entry_cb).
    let startup = match vm.cfg.get(n.as_slice()) {
        Some(Zval::Str(s)) => s.clone(),
        _ => match ini_default(&n) {
            Some(d) => ZStr::from(d),
            None => return Zval::Null,
        },
    };
    #[cfg(feature = "ext-intl")]
    if n == b"intl.default_locale" && startup.is_empty() {
        vm.ext.intl.default_locale = None;
    }
    let mut args = CallArgs::from([Zval::from(n.clone()), Zval::Str(startup.clone())]);
    if matches!(ini_set_impl(vm, &mut args, false), Zval::Bool(false)) || vm.exception.is_some() {
        if let Some(prev) = prev {
            vm.ini.insert(ZStr::from_slice(&n), prev);
        }
        return Zval::Null;
    }
    // restoring is a runtime-stage change, so OnUpdateTimeout re-arms the
    // timer (zend_restore_ini_entry_cb passes ZEND_INI_STAGE_RUNTIME)
    if n == b"max_execution_time" {
        vm.timer.on_update_soft(ini_atoi(startup.as_bytes()), true);
    }
    Zval::Null
}

fn set_include_path(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let old = vm.include_path.clone();
    let new = vm.to_zstr(&arg(a, 0)).unwrap_or_default();
    // zend_alter_ini_entry_ex with PHP_INI_USER: an empty value is refused
    // and the old one stays
    if new.is_empty() {
        return Zval::Bool(false);
    }
    vm.ini.insert(ZStr::from("include_path"), new.clone());
    vm.include_path = new;
    Zval::Str(old)
}

fn get_include_path(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::Str(vm.include_path.clone())
}

/// `dl()` (ext/standard/dl.c:42). The immutable extension registry supports
/// startup loading; request-time loading retains the existing unsupported result.
fn dl(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let f = vm.zval_to_bytes_silent(&arg(a, 0));
    if !vm.ini_on(b"enable_dl") {
        vm.warn("dl(): Dynamically loaded extensions aren't enabled");
        return Zval::Bool(false);
    }
    let maxpathlen = crate::platform::PATH_MAX as usize;
    if f.len() >= maxpathlen {
        vm.warn(format!(
            "dl(): Filename exceeds the maximum allowed length of {maxpathlen} characters"
        ));
        return Zval::Bool(false);
    }
    if f.contains(&b'/') {
        vm.warn("dl(): Temporary module name should contain only filename");
        return Zval::Bool(false);
    }
    // Startup loading uses the php-rs ABI. Request-time mutation is not part
    // of the immutable registry contract.
    vm.warn(format!(
        "dl(): Cannot dynamically load {} - dynamic modules are not supported",
        String::from_utf8_lossy(&f)
    ));
    Zval::Bool(false)
}

/// Look up the request working directory and report any filesystem error.
pub(crate) fn current_working_directory(vm: &Vm) -> std::io::Result<ZStr> {
    use crate::platform::OsStrExt;
    // A deleted working directory makes VCWD_GETCWD fail.
    std::fs::metadata(std::ffi::OsStr::from_bytes(vm.cwd.as_bytes()))?;
    Ok(vm.cwd.clone())
}

fn getcwd(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    match current_working_directory(vm) {
        Ok(cwd) => Zval::Str(cwd),
        Err(_) => Zval::Bool(false),
    }
}

fn chdir(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    use crate::platform::OsStrExt;

    let raw = vm.zval_to_bytes_silent(&arg(a, 0));
    // dir.c:357: open_basedir runs on the path as written
    if crate::builtins::fs::check_open_basedir(vm, &raw) {
        return Zval::Bool(false);
    }
    let path = std::path::Path::new(std::ffi::OsStr::from_bytes(&raw));
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::path::PathBuf::from(std::ffi::OsStr::from_bytes(&vm.cwd)).join(path)
    };
    match std::fs::canonicalize(&path) {
        Ok(path) if path.is_dir() => {
            vm.cwd = ZStr::new(path.into_os_string().into_encoded_bytes());
            vm.ext.stat_cache.clear();
            Zval::Bool(true)
        }
        Ok(_) => chdir_error(vm, libc::ENOTDIR),
        Err(e) => chdir_error(vm, e.raw_os_error().unwrap_or(0)),
    }
}

fn chdir_error(vm: &mut Vm, errno: libc::c_int) -> Zval {
    let msg = crate::builtins::streams::os_error_text(errno);
    vm.warn(format!("chdir(): {msg} (errno {errno})"));
    Zval::Bool(false)
}

/// `chroot()` (ext/standard/dir.c:316). The pinned macOS reference is built
/// with `HAVE_CHROOT` (macOS has the syscall); an unprivileged call warns and
/// returns false, the same as on Linux.
#[cfg(not(target_os = "wasi"))]
fn chroot(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let raw = vm.zval_to_bytes_silent(&arg(a, 0));
    if raw.contains(&0) {
        vm.arg_value_error(1, "must not contain any null bytes");
        return Zval::Null;
    }
    let path = std::ffi::CString::new(raw).expect("null bytes checked above");
    if unsafe { libc::chroot(path.as_ptr()) } != 0 {
        return chroot_error(vm);
    }
    vm.ext.stat_cache.clear();
    // dir.c:334 runs a plain chdir("/"), but the engine resolves relative
    // paths against `cwd`, so track it the way getcwd() would report it.
    if unsafe { libc::chdir(c"/".as_ptr()) } != 0 {
        return chroot_error(vm);
    }
    vm.cwd = ZStr::from("/");
    Zval::Bool(true)
}

#[cfg(not(target_os = "wasi"))]
fn chroot_error(vm: &mut Vm) -> Zval {
    let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
    let msg = crate::builtins::streams::os_error_text(errno);
    vm.warn(format!("chroot(): {msg} (errno {errno})"));
    Zval::Bool(false)
}

fn gc_collect_cycles(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::Long(vm.gc_collect_cycles())
}
fn gc_enabled(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::Bool(crate::vm::gc::enabled())
}
fn gc_enable(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    // zend_builtin_functions.c:186: both go through the INI entry, so
    // ini_get('zend.enable_gc') follows
    set_gc_ini(vm, "1");
    Zval::Null
}
fn gc_disable(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    set_gc_ini(vm, "0");
    Zval::Null
}

/// `zend_alter_ini_entry_chars("zend.enable_gc", ...)`: OnUpdateGCEnabled.
fn set_gc_ini(vm: &mut Vm, value: &str) {
    crate::vm::gc::set_enabled(value != "0");
    vm.ini
        .insert(ZStr::from("zend.enable_gc"), ZStr::from(value));
}
fn gc_mem_caches(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::Long(0)
}
fn gc_status(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let (runs, collected, threshold, roots) = crate::vm::gc::status();
    let mut a = ZArray::new();
    a.set(Key::from("running"), Zval::Bool(crate::vm::gc::active()));
    a.set(Key::from("protected"), Zval::Bool(false));
    a.set(Key::from("full"), Zval::Bool(false));
    a.set(Key::from("runs"), Zval::Long(runs));
    a.set(Key::from("collected"), Zval::Long(collected));
    a.set(Key::from("threshold"), Zval::Long(threshold as i64));
    a.set(
        Key::from("buffer_size"),
        Zval::Long(crate::vm::gc::buf_size() as i64),
    );
    a.set(Key::from("roots"), Zval::Long(roots as i64));
    let (application, collector, destructor, free) = crate::vm::gc::times();
    for (k, v) in [
        ("application_time", application),
        ("collector_time", collector),
        ("destructor_time", destructor),
        ("free_time", free),
    ] {
        a.set(Key::from(k), Zval::Double(v));
    }
    Zval::arr(a)
}

fn memory_get_usage(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let real = to_long(&arg(a, 0)) != 0;
    let n = if real {
        crate::mem::real_usage_now()
    } else {
        crate::mem::usage_now()
    };
    Zval::Long(n as i64)
}

fn memory_get_peak_usage(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let real = to_long(&arg(a, 0)) != 0;
    let n = if real {
        crate::mem::peak_real_usage()
    } else {
        crate::mem::peak_usage()
    };
    Zval::Long(n as i64)
}

fn memory_reset_peak_usage(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    crate::mem::reset_peak();
    Zval::Null
}

fn php_sapi_name(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::from(vm.sapi_name)
}

/// `cli_set_process_title` (sapi/cli/php_cli_process_title.c:26).
fn cli_set_process_title(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let title = vm.zval_to_bytes_silent(&arg(a, 0));
    match crate::ps_title::set_ps_title(&title) {
        crate::ps_title::PsTitleStatus::Success => Zval::Bool(true),
        rc => {
            vm.warn(format!(
                "cli_set_process_title(): cli_set_process_title had an error: {}",
                rc.message()
            ));
            Zval::Bool(false)
        }
    }
}

/// `cli_get_process_title` (sapi/cli/php_cli_process_title.c:47).
fn cli_get_process_title(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    match crate::ps_title::get_ps_title() {
        Ok(t) => Zval::Str(ZStr::from_slice(&t)),
        Err(rc) => {
            vm.warn(format!(
                "cli_get_process_title(): cli_get_process_title had an error: {}",
                rc.message()
            ));
            Zval::Null
        }
    }
}

/// `apache_request_headers()`: cli-server duplicates the request's headers
/// in their original case; the plain CLI SAPI has no such function.
pub(crate) fn apache_request_headers(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(req) = &vm.server_request else {
        return Zval::Bool(false);
    };
    let mut a = ZArray::new();
    for (k, v) in &req.headers_original_case {
        a.set(
            crate::array::Key::from_bytes(k),
            Zval::Str(ZStr::from_slice(v)),
        );
    }
    Zval::arr(a)
}

/// `apache_response_headers()` (`add_response_header`): every pending line as
/// `name => value`, later duplicates overwriting.
pub(crate) fn apache_response_headers(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let mut a = ZArray::new();
    for h in &vm.headers {
        let Some(colon) = h.iter().position(|&c| c == b':') else {
            continue;
        };
        let mut name = &h[..colon];
        while let Some((last, rest)) = name.split_last() {
            if *last != b' ' && *last != b'\t' {
                break;
            }
            name = rest;
        }
        if name.is_empty() {
            continue;
        }
        let value = h[colon + 1..]
            .iter()
            .position(|&c| c != b' ' && c != b'\t')
            .map_or(&b""[..], |i| &h[colon + 1 + i..]);
        a.set(
            crate::array::Key::from_bytes(name),
            Zval::Str(ZStr::from_slice(value)),
        );
    }
    Zval::arr(a)
}

/// `fastcgi_finish_request()` (sapi/fpm/fpm/fpm_main.c:1494): send what has
/// been produced and end the response; the script keeps running afterwards.
/// Writes `data` to the worker's stdout/stderr pipe as a FastCGI STDERR
/// record: the external logger's job in the reference. zlog truncates each
/// forwarded message to `log_limit` and replaces the tail with "...".
pub fn fpm_pipe_stderr(pipe: &crate::vm::FpmPipe, data: &[u8]) {
    pipe.stderr.borrow_mut().extend_from_slice(data);
}

/// `php://stdout` under FPM is the child's stdout pipe, not stderr.
pub fn fpm_pipe_stdout(pipe: &crate::vm::FpmPipe, data: &[u8]) {
    pipe.stdout.borrow_mut().extend_from_slice(data);
}

/// zlog's external logger: send `data` to `FCGI_STDERR` now.
/// `sapi_cgi_log_fastcgi`: join request log lines with `"; "` and no
/// trailing newline, prefixed by `PHP message: `.
pub fn fpm_pipe_external_joined(pipe: &crate::vm::FpmPipe, msg: &[u8]) {
    let mut payload = b"PHP message: ".to_vec();
    payload.extend_from_slice(msg);
    if payload.last() == Some(&b'\n') {
        payload.pop();
    }
    let mut buf = pipe.external.borrow_mut();
    if !buf.is_empty() {
        buf.extend_from_slice(b"; ");
    }
    buf.extend_from_slice(&payload);
}

pub fn fpm_pipe_external(pipe: &crate::vm::FpmPipe, data: &[u8]) {
    if data.is_empty() {
        return;
    }
    pipe.external.borrow_mut().extend_from_slice(data);
    let _ = pipe.fd;
}

/// `zlog_stream_buf_flush`'s external logger call: one finished log line, with
/// its time/level prefix stripped (the message is `data[prefix_len..]`).
pub fn fpm_pipe_external_line(pipe: &crate::vm::FpmPipe, data: &[u8], prefix_len: usize) {
    if data.len() <= prefix_len {
        return;
    }
    let mut msg = &data[prefix_len..];
    msg = msg.strip_suffix(b"\n").unwrap_or(msg);
    // zlog truncates the forwarded message to log_limit, but the "..."
    // occupies the bytes *before* the truncation point, so `limit - 3` of the
    // message survive (the C code keeps limit-3 bytes and ends in "...").
    let mut line = Vec::with_capacity(msg.len() + 8);
    if pipe.log_limit > 3 && msg.len() > pipe.log_limit - 3 {
        line.extend_from_slice(&msg[..pipe.log_limit - 3]);
        line.extend_from_slice(b"...");
    } else {
        line.extend_from_slice(msg);
    }
    line.push(b'\n');
    pipe.external.borrow_mut().extend_from_slice(&line);
}

/// The worker sends the snapshot the builtin leaves behind, so output written
/// after this call never reaches the client.
pub(crate) fn fastcgi_finish_request(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    if vm.sapi_finished {
        return Zval::Bool(false);
    }
    // `fpm_stdio_flush_child` marks the flush on the worker's stderr pipe
    if let Some(pipe) = &vm.fpm_pipe {
        pipe.flush.set(true);
    }
    vm.ob_end_all();
    vm.send_headers();
    vm.headers_sent = true;
    vm.sapi_finished = true;
    let body = vm.take_output();
    vm.capture_output();
    vm.sapi_finished_output = Some(body);
    if let Some(mut hooks) = vm.fpm_worker_hooks.take() {
        if !hooks.flushed {
            (hooks.flush_response)(vm);
            hooks.flushed = true;
        }
        vm.fpm_worker_hooks = Some(hooks);
    }
    Zval::Bool(true)
}

/// `fpm_handle_request(callable $handler): bool`: generic persistent-worker
/// request loop hook for FPM mode. Runs `$handler()` for the current request
/// (or accepts the next FastCGI request on subsequent calls), flushes the HTTP
/// response, and returns `true` while the worker should keep accepting requests.
pub(crate) fn fpm_handle_request(vm: &mut Vm, args: &mut CallArgs) -> Zval {
    let handler = arg(args, 0);
    let Some(mut hooks) = vm.fpm_worker_hooks.take() else {
        return Zval::Bool(false);
    };
    if hooks.first_pending {
        hooks.first_pending = false;
        hooks.flushed = false;
    } else {
        let next = (hooks.next_request)(vm);
        let Some((server, method)) = next else {
            vm.fpm_worker_hooks = Some(hooks);
            return Zval::Bool(false);
        };
        hooks.flushed = false;
        vm.request_method = method;
        vm.response_code = 200;
        vm.headers.clear();
        vm.status_line = None;
        vm.send_default_content_type = true;
        vm.headers_sent = false;
        vm.sapi_finished = false;
        vm.sapi_finished_output = None;
        if vm.ini_on(b"expose_php") {
            vm.headers.push(
                format!(
                    "X-Powered-By: PHP/{}",
                    crate::builtins::constants::PHP_VERSION
                )
                .into_bytes(),
            );
        }
        vm.refresh_request_superglobals(server);
        vm.capture_output();
    }
    vm.fpm_worker_hooks = Some(hooks);

    let _ = vm.call_value(&handler, Vec::new());
    if vm.exception.is_some() || vm.bailout || vm.exiting {
        return Zval::Bool(false);
    }

    if let Some(mut hooks) = vm.fpm_worker_hooks.take() {
        if !hooks.flushed {
            (hooks.flush_response)(vm);
            hooks.flushed = true;
        }
        vm.fpm_worker_hooks = Some(hooks);
    }
    Zval::Bool(true)
}

/// `fpm_get_status()` (fpm_status.c): the pool's counters as an array.
///
/// The worker snapshots the pool and its worker scoreboard on request startup.
pub(crate) fn fpm_get_status(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let Some(fields) = vm.fpm_status.clone() else {
        return Zval::Bool(false);
    };
    let mut a = ZArray::new();
    for (k, v) in fields {
        a.set(crate::array::Key::from_bytes(k.as_bytes()), v);
    }
    Zval::arr(a)
}

/// Module version reported by phpversion(). Unlike the other module lookups,
/// zend_get_module_version uses strlen(), so a NUL terminates the module name.
pub fn extension_version(extension: &[u8]) -> Option<&'static str> {
    let end = extension
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(extension.len());
    super::extensions::find(&extension[..end]).map(|module| module.version())
}

fn phpversion(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    if has_arg(a, 0) && !arg(a, 0).is_null() {
        let extension = vm.zval_to_bytes_silent(&arg(a, 0)).to_ascii_lowercase();
        let end = extension
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(extension.len());
        return vm
            .extension_registry()
            .find(&extension[..end])
            .map_or(Zval::Bool(false), |module| Zval::from(module.version()));
    }
    Zval::from(super::constants::PHP_VERSION)
}

fn zend_version(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    // ZEND_VERSION of the pinned PHP 8.5.14-dev reference.
    Zval::from("4.5.14-dev")
}

#[cfg(not(target_os = "wasi"))]
fn php_uname(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let mode = if has_arg(a, 0) {
        _vm.zval_to_bytes_silent(&arg(a, 0))
    } else {
        b"a".to_vec()
    };
    // php_uname (ext/standard/basic_functions.c): Z_PARAM_STRING + the
    // single-character and mode checks
    if mode.len() != 1 {
        _vm.arg_value_error(1, "must be a single character");
        return Zval::Null;
    }
    if !matches!(mode[0], b'a' | b'm' | b'n' | b'r' | b's' | b'v') {
        _vm.arg_value_error(1, r#"must be one of "a", "m", "n", "r", "s", or "v""#);
        return Zval::Null;
    }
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

/// The environment is process-global, and `std::env::set_var` is not safe to
/// race with `std::env::vars`: take the same lock for reads and writes.
/// A `putenv` still leaks across workers (php-fpm's are separate processes).
static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Hold while reading or writing the process environment.
pub fn env_lock() -> std::sync::MutexGuard<'static, ()> {
    ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// `sapi_getenv`: FCGI/HTTP request params first (fpm/cgi), with the
/// HTTP_PROXY CVE-2016-5385 block from `main/SAPI.c`.
fn sapi_getenv(vm: &Vm, name: &[u8]) -> Option<Vec<u8>> {
    if name.eq_ignore_ascii_case(b"HTTP_PROXY") {
        return None;
    }
    let req = vm.server_request.as_ref()?;
    // Last match wins, matching FCGI_GETENV's overwrite semantics.
    req.server
        .iter()
        .rev()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.clone())
}

fn getenv(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    if !has_arg(a, 0) || arg(a, 0).is_null() {
        if vm.sandbox.is_some() && !crate::sandbox::check_env_read(vm, None) {
            return Zval::Bool(false);
        }
        // `php_load_environment_variables` under FPM: OS environ, then the
        // request's FCGI params (`cgi_php_load_environment_variables`).
        let _guard = env_lock();
        let mut out = ZArray::new();
        for (k, v) in std::env::vars() {
            out.set(Key::from(k.as_str()), Zval::from(v));
        }
        if let Some(req) = vm.server_request.as_ref() {
            for (k, v) in &req.server {
                if k.eq_ignore_ascii_case(b"HTTP_PROXY") {
                    // `check_http_proxy`: keep only a real OS HTTP_PROXY
                    if std::env::var_os("HTTP_PROXY").is_none()
                        && std::env::var_os("http_proxy").is_none()
                    {
                        continue;
                    }
                }
                out.set(
                    Key::from_bytes(k),
                    Zval::Str(crate::zval::ZStr::from_slice(v)),
                );
            }
        }
        return Zval::arr(out);
    }
    let n = vm.zval_to_bytes_silent(&arg(a, 0));
    if vm.sandbox.is_some() && !crate::sandbox::check_env_read(vm, Some(&n)) {
        return Zval::Bool(false);
    }
    // `getenv($name)`: sapi_getenv first, then the process environ.
    if let Some(v) = sapi_getenv(vm, &n) {
        return Zval::Str(crate::zval::ZStr::from_slice(&v));
    }
    let _guard = env_lock();
    match std::env::var(String::from_utf8_lossy(&n).as_ref()) {
        Ok(v) => Zval::from(v),
        Err(_) => Zval::Bool(false),
    }
}

fn putenv(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let s = vm.zval_to_bytes_silent(&arg(a, 0));
    if s.is_empty() || s[0] == b'=' {
        vm.arg_value_error(1, "must have a valid syntax");
        return Zval::Null;
    }
    let s = String::from_utf8_lossy(&s).into_owned();
    let _guard = env_lock();
    match s.split_once('=') {
        Some((k, v)) => unsafe { std::env::set_var(k, v) },
        None => unsafe { std::env::remove_var(&s) },
    }
    Zval::Bool(true)
}

fn microtime(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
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

fn time(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    Zval::Long(d.as_secs() as i64)
}

fn hrtime(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    let nanoseconds: i64 = {
        #[cfg(target_os = "wasi")]
        {
            i64::from(ts.tv_nsec)
        }
        #[cfg(not(target_os = "wasi"))]
        {
            ts.tv_nsec
        }
    };
    if has_arg(a, 0) && crate::vm::ops::truthy(&arg(a, 0)) {
        return Zval::Long(ts.tv_sec * 1_000_000_000 + nanoseconds);
    }
    Zval::arr(ZArray::from_list(vec![
        Zval::Long(ts.tv_sec),
        Zval::Long(nanoseconds),
    ]))
}

/// `time_sleep_until` (basic_functions.c:1214): sleep until an absolute
/// Unix timestamp.
fn time_sleep_until(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let target = crate::vm::ops::to_double(&arg(a, 0));
    // UINT64_MAX / 1e9
    const TOP: f64 = (u64::MAX / 1_000_000_000) as f64;
    if !(0.0..=TOP).contains(&target) {
        vm.arg_value_error(1, &format!("must be between 0 and {}", TOP as u64));
        return Zval::Null;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    if target < now {
        vm.warn(
            "time_sleep_until(): Argument #1 ($timestamp) must be greater than or equal to the current time",
        );
        return Zval::Bool(false);
    }
    let dur = std::time::Duration::from_secs_f64(target - now);
    Zval::Bool(vm.sleep_interruptible(dur))
}

fn usleep(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let us = to_long(&arg(a, 0));
    if us < 0 {
        vm.arg_value_error(1, "must be greater than or equal to 0");
        return Zval::Null;
    }
    vm.usleep_interruptible(us as u32);
    Zval::Null
}

fn time_nanosleep(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let sec = to_long(&arg(a, 0));
    let nsec = to_long(&arg(a, 1));
    if sec < 0 {
        vm.arg_value_error(1, "must be greater than or equal to 0");
        return Zval::Null;
    }
    if nsec < 0 {
        vm.arg_value_error(2, "must be greater than or equal to 0");
        return Zval::Null;
    }
    if nsec > 999_999_999 {
        vm.throw_error(
            "ValueError",
            "Nanoseconds was not in the range 0 to 999 999 999 or seconds was negative",
        );
        return Zval::Null;
    }
    if !vm.sleep_interruptible(std::time::Duration::new(sec as u64, nsec as u32)) {
        return Zval::Null;
    }
    Zval::Bool(true)
}

fn sleep(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let s = to_long(&arg(a, 0));
    if s < 0 {
        vm.arg_value_error(1, "must be greater than or equal to 0");
        return Zval::Null;
    }
    // the reference's SIGALRM cuts the sleep short at the limit; PHP returns
    // the seconds left instead (php_sleep's `ret`), 0 here being the same
    if !vm.sleep_interruptible(std::time::Duration::from_secs(s as u64)) {
        return Zval::Long(s);
    }
    Zval::Long(0)
}

/// `set_time_limit` (main.c:1663): it only alters the `max_execution_time`
/// entry as PHP_INI_USER, so `OnUpdateTimeout` re-arms the timer. A negative
/// value is accepted and, like 0, leaves no deadline.
fn set_time_limit(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let secs = to_long(&arg(a, 0));
    let mut args = CallArgs::from([
        Zval::from("max_execution_time"),
        Zval::from(secs.to_string()),
    ]);
    ini_set_impl(vm, &mut args, false);
    Zval::Bool(true)
}

/// One `opt_struct` entry: a short option char or a long name, and whether
/// the value is required (1) or optional (2).
struct OptSpec {
    chr: u8,
    need_param: u8,
    name: Option<Vec<u8>>,
}

/// `parse_opts` (basic_functions.c:894): "ab:c::" -> three entries.
fn parse_opts(o: &[u8]) -> Vec<OptSpec> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < o.len() && o[i].is_ascii_alphanumeric() {
        let chr = o[i];
        i += 1;
        let mut need_param = 0;
        if o.get(i) == Some(&b':') {
            need_param = 1;
            i += 1;
            if o.get(i) == Some(&b':') {
                need_param = 2;
                i += 1;
            }
        }
        out.push(OptSpec {
            chr,
            need_param,
            name: None,
        });
    }
    out
}

/// One `php_getopt` result; `invalid` is PHP_GETOPT_INVALID_ARG.
struct GetoptOut {
    /// `php_optidx`: the entry that matched
    idx: usize,
    arg: Option<Vec<u8>>,
    invalid: bool,
}

/// `php_getopt` (main/getopt.c:55). `None` is EOF. `optchr`/`dash` are the C
/// statics, carried by the caller across one getopt() call.
fn php_getopt(
    argv: &[Vec<u8>],
    opts: &[OptSpec],
    optchr: &mut usize,
    dash: &mut bool,
    optind: &mut usize,
) -> Option<GetoptOut> {
    let mut idx: isize = -1;
    // mirrors the C static of the same name; assigned before every read
    let mut arg_start;
    if *optind >= argv.len() {
        return None;
    }
    let cur = argv[*optind].as_slice();
    if !*dash {
        // a lone "-" is stdin, not an option list
        if cur.first() != Some(&b'-') || cur.len() < 2 {
            return None;
        }
    }
    if cur.len() > 1 && cur[1] == b'-' {
        if cur.len() == 2 {
            *optind += 1;
            return None;
        }
        arg_start = 2;
        // <arg>=<val>
        let mut arg_end = cur.len() - 1;
        if let Some(p) = cur[2..arg_end].iter().position(|&c| c == b'=') {
            arg_end = p;
            arg_start += 1;
        } else {
            arg_end -= 1;
        }
        loop {
            idx += 1;
            let Some(o) = opts.get(idx as usize) else {
                *optind += 1;
                return Some(GetoptOut {
                    idx: 0,
                    arg: None,
                    invalid: true,
                });
            };
            if o.chr == b'-' && o.name.is_none() {
                // the sentinel: option not found
                *optind += 1;
                return Some(GetoptOut {
                    idx: 0,
                    arg: None,
                    invalid: true,
                });
            }
            if let Some(n) = &o.name
                && cur[2..].starts_with(n)
                && arg_end == n.len()
            {
                break;
            }
        }
        *optchr = 0;
        *dash = false;
        arg_start += opts[idx as usize].name.as_deref().map_or(0, <[u8]>::len);
    } else {
        if !*dash {
            *dash = true;
            *optchr = 1;
        }
        if cur.get(*optchr) == Some(&b':') {
            *dash = false;
            *optind += 1;
            return Some(GetoptOut {
                idx: 0,
                arg: None,
                invalid: true,
            });
        }
        arg_start = 1 + *optchr;
    }
    if idx < 0 {
        loop {
            idx += 1;
            let Some(o) = opts.get(idx as usize) else {
                return Some(GetoptOut {
                    idx: 0,
                    arg: None,
                    invalid: true,
                });
            };
            if o.chr == b'-' && o.name.is_none() {
                if cur.get(*optchr + 1).is_none() {
                    *dash = false;
                    *optind += 1;
                } else {
                    *optchr += 1;
                }
                return Some(GetoptOut {
                    idx: 0,
                    arg: None,
                    invalid: true,
                });
            }
            if cur.get(*optchr) == Some(&o.chr) {
                break;
            }
        }
    }
    let spec = &opts[idx as usize];
    let mut arg = None;
    if spec.need_param > 0 {
        // -<arg> <val>, -<arg>=<val> or -<arg><val>
        *dash = false;
        if cur.get(arg_start).is_none() {
            *optind += 1;
            if *optind == argv.len() {
                if spec.need_param == 1 {
                    return Some(GetoptOut {
                        idx: idx as usize,
                        arg: None,
                        invalid: true,
                    });
                }
            } else if spec.need_param == 1 {
                arg = Some(argv[*optind].clone());
                *optind += 1;
            }
        } else if cur[arg_start] == b'=' {
            arg_start += 1;
            arg = Some(cur[arg_start..].to_vec());
            *optind += 1;
        } else {
            arg = Some(cur[arg_start..].to_vec());
            *optind += 1;
        }
    } else if arg_start >= 2 && cur[1] != b'-' {
        // several short options in one argument
        if cur.get(*optchr + 1).is_none() {
            *dash = false;
            *optind += 1;
        } else {
            *optchr += 1;
        }
    } else {
        *optind += 1;
    }
    Some(GetoptOut {
        idx: idx as usize,
        arg,
        invalid: false,
    })
}

/// `getopt()` (basic_functions.c:933): parses the process argv.
fn getopt(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let options = vm.zval_to_bytes_silent(&arg(a, 0));
    let mut opts = parse_opts(&options);
    if let Some(arr) = a.get(1).and_then(|v| v.deref().as_arr().cloned()) {
        for (_, v) in arr.iter() {
            let mut name = vm.zval_to_bytes_silent(&v.deref());
            let mut need_param = 0;
            if name.last() == Some(&b':') {
                name.pop();
                need_param = 1;
                if name.last() == Some(&b':') {
                    name.pop();
                    need_param = 2;
                }
            }
            opts.push(OptSpec {
                chr: 0,
                need_param,
                name: Some(name),
            });
        }
    }
    // the '-' sentinel ends the table (basic_functions.c:1040)
    opts.push(OptSpec {
        chr: b'-',
        need_param: 0,
        name: None,
    });
    if let Some(Zval::Ref(r)) = a.get(2).as_deref() {
        r.set(Zval::Long(1));
    }
    let argv: Vec<Vec<u8>> = vm.argv.iter().map(|s| s.as_bytes().to_vec()).collect();
    let mut out = ZArray::new();
    let (mut optchr, mut dash, mut optind) = (0, false, 1usize);
    while let Some(r) = php_getopt(&argv, &opts, &mut optchr, &mut dash, &mut optind) {
        if r.invalid {
            continue;
        }
        let optname: Vec<u8> = match &opts[r.idx].name {
            Some(n) => n.clone(),
            None => vec![opts[r.idx].chr],
        };
        let val = match &r.arg {
            Some(s) => Zval::Str(ZStr::from_slice(s)),
            None => Zval::Bool(false),
        };
        // a numeric name is an index key unless it has a leading zero
        let key = match crate::vm::ops::is_numeric_str(&optname, false) {
            Some(crate::vm::ops::NumInfo {
                num: crate::vm::ops::Num::Long(i),
                ..
            }) if !(optname.len() > 1 && optname[0] == b'0') => Some(Key::Int(i)),
            _ => None,
        };
        let slot = match key {
            Some(k) => out.lookup_or_insert(k, Zval::Undef),
            None => out.lookup_or_insert(Key::from_bytes(&optname), Zval::Undef),
        };
        out.update_at(slot.0, |slot| {
            if matches!(slot.deref(), Zval::Undef) {
                *slot = val;
            } else {
                // a repeated option collects its values in a list; the first
                // value becomes element 0 (convert_to_array)
                if !matches!(slot.deref(), Zval::Arr(_)) {
                    let first = std::mem::replace(slot, Zval::arr(ZArray::new()));
                    if let Zval::Arr(arr) = slot {
                        ArrayHandle::make_mut(arr).push(first);
                    }
                }
                if let Zval::Arr(arr) = slot {
                    ArrayHandle::make_mut(arr).push(val);
                }
            }
        });
    }
    if let Some(Zval::Ref(r)) = a.get(2).as_deref() {
        r.set(Zval::Long(optind as i64));
    }
    Zval::arr(out)
}

fn extension_loaded(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let name = vm.zval_to_bytes_silent(&arg(a, 0));
    Zval::Bool(vm.extension_registry().find(&name).is_some())
}

// Keep the existing Rust API available while callers move to the registry.
pub use super::extensions::EXTENSIONS;

/// `get_loaded_extensions()` (zend_builtin_functions.c): PHP modules in
/// module_registry order, or the separate Zend extension list.
fn get_loaded_extensions(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let zend = has_arg(a, 0) && crate::vm::ops::truthy(&arg(a, 0));
    Zval::arr(
        vm.extension_registry()
            .definitions()
            .iter()
            .filter(|module| !zend || module.is_zend_extension)
            .map(|module| Zval::from(module.name))
            .collect(),
    )
}

#[cfg(not(target_os = "wasi"))]
fn getmypid(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::Long(std::process::id() as i64)
}

/// `php_statpage` (pageinfo.c:45): the main script's stat, or the process
/// ids when there is no source file (`php -r`).
fn statpage(vm: &mut Vm) -> crate::builtins::fs::PageStat {
    if let Some(p) = &vm.page_stat {
        return *p;
    }
    let f = vm.main_file.clone();
    let st = crate::builtins::fs::do_stat(vm, f.as_bytes(), 0);
    let p = match st {
        Some(s) => crate::builtins::fs::PageStat {
            uid: s.uid,
            gid: s.gid,
            inode: s.ino,
            mtime: s.mtime,
        },
        None => crate::builtins::fs::PageStat {
            uid: crate::platform::uid() as i64,
            gid: crate::platform::gid() as i64,
            inode: -1,
            mtime: -1,
        },
    };
    vm.page_stat = Some(p);
    p
}

fn getmyuid(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let uid = statpage(vm).uid;
    if uid < 0 {
        Zval::Bool(false)
    } else {
        Zval::Long(uid)
    }
}

fn getmygid(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let gid = statpage(vm).gid;
    if gid < 0 {
        Zval::Bool(false)
    } else {
        Zval::Long(gid)
    }
}

fn getmyinode(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let i = statpage(vm).inode;
    if i < 0 {
        Zval::Bool(false)
    } else {
        Zval::Long(i)
    }
}

fn getlastmod(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let m = statpage(vm).mtime;
    if m < 0 {
        Zval::Bool(false)
    } else {
        Zval::Long(m)
    }
}

/// `php_get_current_user()` (pageinfo.c:21): the passwd name of the
/// effective uid, then $USER/$LOGNAME, then "".
#[cfg(not(target_os = "wasi"))]
fn get_current_user(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let pw = unsafe { libc::getpwuid(libc::geteuid()) };
    if !pw.is_null() {
        let name = unsafe { std::ffi::CStr::from_ptr((*pw).pw_name) };
        return Zval::Str(ZStr::new(name.to_bytes().to_vec()));
    }
    for k in ["USER", "LOGNAME"] {
        if let Ok(v) = std::env::var(k)
            && !v.is_empty()
        {
            return Zval::Str(ZStr::from(v));
        }
    }
    Zval::Str(ZStr::empty())
}

/// `get_extension_funcs()` (Zend/zend_builtin_functions.c:2263).
fn get_extension_funcs(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let name = vm.zval_to_bytes_silent(&arg(a, 0)).to_ascii_lowercase();
    // Zend accepts this historical alias only for get_extension_funcs().
    let name = if name == b"zend" {
        b"Core".as_slice()
    } else {
        &name
    };
    let Some(module) = vm.extension_registry().find(name) else {
        return Zval::Bool(false);
    };
    let names = vm.extension_registry().function_names(module.name);
    if names.is_empty() {
        Zval::Bool(false)
    } else {
        Zval::arr(names.into_iter().map(Zval::from).collect())
    }
}

fn sys_get_temp_dir(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    if let Some(d) = vm.ini.get(b"sys_temp_dir".as_slice())
        && !d.is_empty()
    {
        return Zval::Str(d.clone());
    }
    Zval::from(
        std::env::temp_dir()
            .to_string_lossy()
            .trim_end_matches('/')
            .to_string(),
    )
}

/// `getrusage()` (ext/standard/basic_functions.c): RUSAGE_SELF unless mode is
/// 1 (children); the fields come straight from libc.
#[cfg(not(target_os = "wasi"))]
fn getrusage(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let mode = to_long(&arg(a, 0));
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    let who = if mode == 1 {
        libc::RUSAGE_CHILDREN
    } else {
        libc::RUSAGE_SELF
    };
    if unsafe { libc::getrusage(who, &mut u) } != 0 {
        return Zval::Bool(false);
    }
    let mut r = ZArray::new();
    // ext/standard/basic_functions.c lists the fields in this order
    let fields: [(&str, i64); 17] = [
        ("ru_oublock", u.ru_oublock as i64),
        ("ru_inblock", u.ru_inblock as i64),
        ("ru_msgsnd", u.ru_msgsnd as i64),
        ("ru_msgrcv", u.ru_msgrcv as i64),
        ("ru_maxrss", u.ru_maxrss as i64),
        ("ru_ixrss", u.ru_ixrss as i64),
        ("ru_idrss", u.ru_idrss as i64),
        ("ru_minflt", u.ru_minflt as i64),
        ("ru_majflt", u.ru_majflt as i64),
        ("ru_nsignals", u.ru_nsignals as i64),
        ("ru_nvcsw", u.ru_nvcsw as i64),
        ("ru_nivcsw", u.ru_nivcsw as i64),
        ("ru_nswap", u.ru_nswap as i64),
        ("ru_utime.tv_usec", u.ru_utime.tv_usec as i64),
        ("ru_utime.tv_sec", u.ru_utime.tv_sec as i64),
        ("ru_stime.tv_usec", u.ru_stime.tv_usec as i64),
        ("ru_stime.tv_sec", u.ru_stime.tv_sec as i64),
    ];
    for (k, v) in fields {
        r.set(Key::from(k), Zval::Long(v));
    }
    let _ = vm;
    Zval::arr(r)
}

/// `sys_getloadavg()`: getloadavg(3), three doubles.
#[cfg(not(target_os = "wasi"))]
fn sys_getloadavg(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let mut load = [0f64; 3];
    if unsafe { libc::getloadavg(load.as_mut_ptr(), 3) } == -1 {
        return Zval::Bool(false);
    }
    Zval::arr(load.iter().map(|d| Zval::Double(*d)).collect::<ZArray>())
}

/// `connection_status`/`connection_aborted`: the CLI never records an abort
/// (`PG(connection_status)` stays 0).
fn connection_status(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::Long(0)
}
fn connection_aborted(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    connection_status(vm, a)
}

/// `ignore_user_abort`: the old value, after optionally rewriting the
/// directive (basic_functions.c:2133).
fn ignore_user_abort(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let v = arg(a, 0);
    let old = match vm.ini.get(b"ignore_user_abort".as_slice()) {
        Some(s) => ini_parse_bool(s.as_bytes()),
        None => false,
    };
    if !v.is_null() {
        let on = crate::vm::ops::truthy(&v);
        vm.ini.insert(
            ZStr::from("ignore_user_abort"),
            ZStr::from(if on { "1" } else { "0" }),
        );
    }
    Zval::Long(old as i64)
}

/// `zend_ini_parse_bool` (zend_ini.c:563).
pub(super) fn ini_parse_bool(s: &[u8]) -> bool {
    let ci = |w: &[u8]| s.len() == w.len() && s.eq_ignore_ascii_case(w);
    if ci(b"true") || ci(b"yes") || ci(b"on") {
        return true;
    }
    let t = String::from_utf8_lossy(s);
    crate::builtins::math::strtol_base(t.as_bytes(), 10) != 0
}

fn noop_true(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::Bool(true)
}

/// `header()`: `sapi_header_op`, whose only surviving side effect for the CLI
/// is the Content-Type and response-code bookkeeping. The cli-server SAPI also
/// keeps the line, and `$replace` picks SAPI_HEADER_REPLACE vs _ADD.
fn header(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let line = vm.zval_to_bytes_silent(&arg(a, 0));
    let replace = if has_arg(a, 1) {
        crate::vm::ops::truthy(&arg(a, 1))
    } else {
        true
    };
    let saved = std::mem::replace(&mut vm.sapi_header_replace, replace);
    vm.header_op(&line);
    vm.sapi_header_replace = saved;
    Zval::Null
}

/// `header_remove()`: `SAPI_HEADER_DELETE`/`DELETE_ALL`.
fn header_remove(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let name = if has_arg(a, 0) && !arg(a, 0).is_null() {
        Some(vm.zval_to_bytes_silent(&arg(a, 0)))
    } else {
        None
    };
    if vm.headers_sent {
        vm.header_op(name.as_deref().unwrap_or(b"")); // "already sent" warning
        return Zval::Null;
    }
    let Some(name) = name else {
        vm.headers.clear();
        #[cfg(feature = "ext-xdebug")]
        if let Some(state) = vm.ext.xdebug.as_mut() {
            state.headers.clear();
        }
        return Zval::Null;
    };
    if name.contains(&b':') {
        vm.warn("Header to delete may not contain colon.");
        return Zval::Null;
    }
    vm.header_remove_named(&name);
    Zval::Null
}

/// `header_register_callback()` (SAPI.c:111).
fn header_register_callback(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let cb = arg(a, 0);
    if !vm.is_callable(&cb, None) {
        vm.type_error(format!(
            "header_register_callback(): Argument #1 ($callback) must be a valid callback, {}",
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
    // a callback registered after the headers went out is dropped: it would
    // never run (SAPI.c:118)
    vm.header_callback = if vm.headers_sent { None } else { Some(cb) };
    Zval::Bool(true)
}

/// `headers_sent()`: reports where output started once the SAPI saw any.
fn headers_sent(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let (file, line) = match (&vm.output_start, vm.headers_sent) {
        (Some((f, l)), true) => (f.clone(), *l),
        _ => (ZStr::empty(), 0),
    };
    if a.len() >= 2
        && let Zval::Ref(r) = &(*a.at(1))
    {
        r.set(Zval::Long(line as i64));
    }
    if let Some(Zval::Ref(r)) = a.first().as_deref() {
        if r.has_sources() {
            // typed reference: the new string is stored before the old
            // value's destructor (`zend_try_assign_typed_ref_string`)
            r.set(Zval::Str(file));
        } else {
            // `zval_ptr_safe_dtor` nulls the zval before the destructor, so
            // a throwing destructor observes null, not the incoming string
            let old = r.set(Zval::Null);
            drop(old);
            if crate::object::dtors_pending() {
                vm.run_dtors();
            }
            if vm.exception.is_none() && !vm.bailout {
                r.set(Zval::Str(file));
            }
        }
    }
    Zval::Bool(vm.headers_sent)
}

/// `headers_list()`: the CLI's header handler drops every line, so the list
/// stays empty; the cli-server SAPI keeps them.
fn headers_list(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::arr(ZArray::from_list(
        vm.headers
            .iter()
            .map(|h| Zval::Str(ZStr::from_slice(h)))
            .collect(),
    ))
}

/// `http_response_code()` (head.c:370).
fn http_response_code(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let code = if has_arg(a, 0) {
        crate::vm::ops::to_long(&arg(a, 0))
    } else {
        0
    };
    if code != 0 {
        if vm.headers_sent {
            let msg = match &vm.output_start {
                Some((f, l)) => format!(
                    "http_response_code(): Cannot set response code - headers already sent \
                     (output started at {}:{l})",
                    f.to_string_lossy()
                ),
                None => "http_response_code(): Cannot set response code - headers already sent"
                    .to_string(),
            };
            vm.warn(msg);
            return Zval::Bool(false);
        }
        if vm.status_line.is_some() {
            vm.warn("http_response_code(): Calling http_response_code() after header('HTTP/...') has no effect");
        }
        let old = vm.response_code;
        vm.response_code = code;
        return if old != 0 {
            Zval::Long(old)
        } else {
            Zval::Bool(true)
        };
    }
    if vm.response_code == 0 {
        Zval::Bool(false)
    } else {
        Zval::Long(vm.response_code)
    }
}

/// `php_assert` state indices into `ExtState::assert_flags`.
const ASSERT_ACTIVE: usize = 0;
const ASSERT_BAIL: usize = 1;
const ASSERT_WARNING: usize = 2;
const ASSERT_EXCEPTION: usize = 3;

/// `assert()` (assert.c:175). A call the compiler recognizes skips this when
/// `zend.assertions <= 0`; a dynamic one reaches it and returns true then.
fn assert_fn(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    if !vm.ext.assert_flags[ASSERT_ACTIVE] || vm.assertions <= 0 {
        return Zval::Bool(true);
    }
    let v = arg(a, 0);
    if crate::vm::ops::truthy(&v) {
        return Zval::Bool(true);
    }
    let desc = if has_arg(a, 1) { arg(a, 1) } else { Zval::Null };
    if let Zval::Obj(o) = &desc
        && o.ce().is_subclass_of_name(b"throwable")
    {
        vm.throw(o.clone());
        return Zval::Null;
    }
    let desc_str = match &desc {
        Zval::Null => None,
        d => Some(vm.zval_to_bytes_silent(d)),
    };
    if let Some(cb) = vm.ext.assert_callback.clone() {
        let (file, line) = vm.executed_location();
        let mut args = vec![Zval::Str(file), Zval::Long(line as i64), Zval::Null];
        if let Some(d) = &desc_str {
            args.push(Zval::Str(ZStr::new(d.clone())));
        }
        // call_user_function's own check: a bad callback throws "Invalid
        // callback ..." instead of the call failing later
        let mut cname = ZStr::empty();
        if vm.is_callable(&cb, Some(&mut cname)) {
            vm.call_value(&cb, args);
        } else if vm.exception.is_none() {
            vm.plain_error(format!(
                "Invalid callback {}, function \"{}\" not found or invalid function name",
                cname.to_string_lossy(),
                cname.to_string_lossy()
            ));
        }
    }
    if vm.ext.assert_flags[ASSERT_EXCEPTION] {
        // the message is the description; a null one (assert($x, null)) leaves
        // the AssertionError empty
        let m = desc_str.unwrap_or_default();
        vm.throw_error_bytes("AssertionError", &m);
        if vm.ext.assert_flags[ASSERT_BAIL] {
            // bail reports the AssertionError uncaught and stops the request
            vm.uncaught_exception();
            vm.fatal_bailout();
            return Zval::Null;
        }
    } else if vm.ext.assert_flags[ASSERT_WARNING] {
        let m = match &desc_str {
            Some(d) => d.clone(),
            None => b"Assertion".to_vec(),
        };
        let mut full = m;
        full.extend_from_slice(b" failed");
        vm.docref_warning("assert", &full);
    }
    if vm.ext.assert_flags[ASSERT_BAIL] {
        // the callback may have thrown. Report that as a warning, then
        // stop the request (assert.c: zend_exception_error + unwind_exit)
        if vm.exception.is_some() {
            vm.uncaught_exception_with(E::WARNING);
        }
        if vm.exception.is_none() {
            vm.exiting = true;
        }
        return Zval::Null;
    }
    Zval::Bool(false)
}

fn assert_options(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let what = to_long(&arg(a, 0));
    let set = has_arg(a, 1);
    match what {
        1..=5 => {}
        _ => {
            vm.arg_value_error(1, "must be an ASSERT_* constant");
            return Zval::Null;
        }
    }
    if what == 2 {
        let old = match vm.ext.assert_callback.clone() {
            Some(v) => v,
            None => Zval::Null,
        };
        if set {
            let v = arg(a, 1);
            vm.ext.assert_callback = if matches!(v, Zval::Null) {
                None
            } else {
                Some(v)
            };
        }
        return old;
    }
    let idx = match what {
        1 => ASSERT_ACTIVE,
        3 => ASSERT_BAIL,
        4 => ASSERT_WARNING,
        _ => ASSERT_EXCEPTION,
    };
    let old = vm.ext.assert_flags[idx];
    if set {
        // the string goes through the INI handler, so ini_get() agrees, but
        // ZEND_INI_STAGE_ASSERT_OPTIONS suppresses the deprecation
        let s = vm.zval_to_bytes_silent(&arg(a, 1));
        vm.ext.assert_no_deprecate += 1;
        let name = match idx {
            ASSERT_ACTIVE => "assert.active",
            ASSERT_BAIL => "assert.bail",
            ASSERT_WARNING => "assert.warning",
            _ => "assert.exception",
        };
        let mut args = CallArgs::from([Zval::from(name), Zval::Str(ZStr::new(s))]);
        ini_set_impl(vm, &mut args, false);
        vm.ext.assert_no_deprecate -= 1;
    }
    Zval::Long(old as i64)
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    php_function!("Core", error_reporting(php_param!(error_level: (null|int) = php_default!(null))) -> int),
    php_function!("Core", set_error_handler(
        php_param!(callback: (null|callable)),
        php_param!(error_levels: int = php_constant_default!(E_ALL))
    ) -> none),
    php_function!("Core", restore_error_handler() -> true),
    php_function!("Core", get_error_handler() -> (null|callable)),
    php_function!("Core", set_exception_handler(php_param!(callback: (null|callable))) -> none),
    php_function!("Core", restore_exception_handler() -> true),
    php_function!("Core", get_exception_handler() -> (null|callable)),
    php_function!("Core", trigger_error(
        php_param!(message: string),
        php_param!(error_level: int = php_constant_default!(E_USER_NOTICE))
    ) -> true),
    php_function!("Core", "user_error" => trigger_error(
        php_param!(message: string),
        php_param!(error_level: int = php_constant_default!(E_USER_NOTICE))
    ) -> true),
    php_function!("standard", error_log(
        php_param!(message: string),
        php_param!(message_type: int = php_default!(0)),
        php_param!(destination: (null|string) = php_default!(null)),
        php_param!(additional_headers: (null|string) = php_default!(null))
    ) -> bool),
    php_function!("standard", error_get_last() -> (null|array)),
    php_function!("standard", error_clear_last() -> void),
    php_function!("Core", debug_backtrace(
        php_param!(options: int = php_constant_default!(DEBUG_BACKTRACE_PROVIDE_OBJECT)),
        php_param!(limit: int = php_default!(0))
    ) -> array),
    php_function!("Core", debug_print_backtrace(
        php_param!(options: int = php_default!(0)),
        php_param!(limit: int = php_default!(0))
    ) -> void),
    php_function!("standard", register_shutdown_function(
        php_param!(callback: callable),
        php_param!(...args: mixed)
    ) -> void),
    php_function!("standard", register_tick_function(
        php_param!(callback: callable),
        php_param!(...args: mixed)
    ) -> bool),
    php_function!("standard", unregister_tick_function(php_param!(callback: callable)) -> void),
    php_function!("standard", ini_get(php_param!(option: string)) -> (false|string)),
    php_function!("standard", ini_get_all(
        php_param!(extension: (null|string) = php_default!(null)),
        php_param!(details: bool = php_default!(true))
    ) -> (false|array)),
    php_function!("standard", ini_set(
        php_param!(option: string),
        php_param!(value: (bool|null|int|float|string))
    ) -> (false|string)),
    php_function!("standard", ini_parse_quantity(php_param!(shorthand: string)) -> int),
    php_function!("standard", "ini_alter" => ini_set(
        php_param!(option: string),
        php_param!(value: (bool|null|int|float|string))
    ) -> (false|string)),
    php_function!("standard", ini_restore(php_param!(option: string)) -> void),
    php_function!("standard", set_include_path(php_param!(include_path: string)) -> (false|string)),
    php_function!("standard", get_include_path() -> (false|string)),
    php_function!("standard", dl(php_param!(extension_filename: string)) -> bool),
    php_function!("standard", cli_set_process_title(php_param!(title: string)) -> bool),
    php_function!("standard", cli_get_process_title() -> (null|string)),
    php_function!("Core", gc_collect_cycles() -> int),
    php_function!("Core", gc_enabled() -> bool),
    php_function!("Core", gc_enable() -> void),
    php_function!("Core", gc_disable() -> void),
    php_function!("Core", gc_mem_caches() -> int),
    php_function!("Core", gc_status() -> array),
    php_function!("standard", memory_get_usage(php_param!(real_usage: bool = php_default!(false))) -> int),
    php_function!("standard", memory_get_peak_usage(php_param!(real_usage: bool = php_default!(false))) -> int),
    php_function!("standard", memory_reset_peak_usage() -> void),
    php_function!("standard", php_sapi_name() -> (false|string)),
    php_function!("standard", phpversion(php_param!(extension: (null|string) = php_default!(null))) -> (false|string)),
    php_function!("Core", zend_version() -> string),
    #[cfg(not(target_os = "wasi"))]
    php_function!("standard", php_uname(
        php_param!(mode: string = ("'a'", crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"a")))))
    ) -> string),
    php_function!("standard", getenv(
        php_param!(name: (null|string) = php_default!(null)),
        php_param!(local_only: bool = php_default!(false))
    ) -> (false|string|array)),
    php_function!("standard", putenv(php_param!(assignment: string)) -> bool),
    php_function!("standard", microtime(php_param!(as_float: bool = php_default!(false))) -> (float|string)),
    php_function!("date", time() -> int),
    php_function!("standard", hrtime(php_param!(as_number: bool = php_default!(false))) -> (false|int|float|array)),
    php_function!("standard", usleep(php_param!(microseconds: int)) -> void),
    php_function!("standard", time_sleep_until(php_param!(timestamp: float)) -> bool),
    php_function!("standard", time_nanosleep(php_param!(seconds: int), php_param!(nanoseconds: int)) -> (bool|array)),
    php_function!("standard", sleep(php_param!(seconds: int)) -> int),
    php_function!("standard", getopt(
        php_param!(short_options: string),
        php_param!(long_options: array = ("[]", crate::constexpr::CExpr::Lit(crate::builtins::signatures::empty_array_default()))),
        php_param!(&rest_index: none = php_default!(null))
    ) -> (false|array)),
    php_function!("standard", set_time_limit(php_param!(seconds: int)) -> bool),
    php_function!("Core", extension_loaded(php_param!(extension: string)) -> bool),
    php_function!("Core", get_loaded_extensions(php_param!(zend_extensions: bool = php_default!(false))) -> array),
    #[cfg(not(target_os = "wasi"))]
    php_function!("standard", getmypid() -> (false|int)),
    php_function!("standard", getmyuid() -> (false|int)),
    php_function!("standard", getmygid() -> (false|int)),
    php_function!("standard", getmyinode() -> (false|int)),
    php_function!("standard", getlastmod() -> (false|int)),
    #[cfg(not(target_os = "wasi"))]
    php_function!("standard", get_current_user() -> string),
    #[cfg(not(target_os = "wasi"))]
    php_function!("standard", getrusage(php_param!(mode: int = php_default!(0))) -> (false|array)),
    #[cfg(not(target_os = "wasi"))]
    php_function!("standard", sys_getloadavg() -> (false|array)),
    php_function!("standard", connection_aborted() -> int),
    php_function!("Core", get_extension_funcs(php_param!(extension: string)) -> (false|array)),
    php_function!("standard", get_cfg_var(php_param!(option: string)) -> (false|string|array)),
    php_function!("standard", getcwd() -> (false|string)),
    php_function!("standard", chdir(php_param!(directory: string)) -> bool),
    #[cfg(not(target_os = "wasi"))]
    php_function!("standard", chroot(php_param!(directory: string)) -> bool),
    php_function!("standard", sys_get_temp_dir() -> string),
    php_function!("standard", headers_sent(
        php_param!(&filename: none = php_default!(null)),
        php_param!(&line: none = php_default!(null))
    ) -> bool),
    php_function!("standard", header_register_callback(php_param!(callback: callable)) -> bool),
    php_function!("standard", headers_list() -> array),
    php_function!("standard", header(
        php_param!(header: string),
        php_param!(replace: bool = php_default!(true)),
        php_param!(response_code: int = php_default!(0))
    ) -> void),
    php_function!("standard", header_remove(php_param!(name: (null|string) = php_default!(null))) -> void),
    php_function!("standard", http_response_code(php_param!(response_code: int = php_default!(0))) -> (bool|int)),
    php_function!("standard", ignore_user_abort(php_param!(enable: (bool|null) = php_default!(null))) -> int),
    php_function!("standard", connection_status() -> int),
    crate::builtins::signatures::Function {
        name: "ob_implicit_flush_dummy",
        module: "Core",
        handler: noop_true,
        signature: None,
    },
    php_function!("standard", "assert" => assert_fn(
        php_param!(assertion: mixed),
        php_param!(description: [crate::types::TypeDecl { mask: 33, classes: vec![crate::types::TypeClass::Name(crate::zval::ZStr::from_slice(b"Throwable"))] }] = php_default!(null))
    ) -> bool),
    php_function!("standard", assert_options(
        php_param!(option: int),
        php_param!(value: mixed = ("UNKNOWN", crate::constexpr::CExpr::Const { name: crate::zval::ZStr::from_slice(b"UNKNOWN"), fallback: None, line: 2 }))
    ) -> mixed; flags: 2048, attrs: vec![crate::func::AttrDecl { name: crate::zval::ZStr::from_slice(b"Deprecated"), args: vec![(Some(crate::zval::ZStr::from_slice(b"since")), crate::constexpr::CExpr::Lit(crate::zval::Zval::Str(crate::zval::ZStr::from_slice(b"8.3"))))], line: 1, strict_types: false, validation_error: None }], line_start: 2, line_end: 2),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// `-d error_log=...`: the startup ini scanner substitutes constants and
    /// folds the bit operators (`zend_ini_scanner.l` ST_VALUE)
    #[test]
    fn ini_value_scanner() {
        let mut vm = Vm::new();
        let eval = |vm: &mut Vm, v: &str| String::from_utf8(ini_eval(vm, v.as_bytes())).unwrap();
        assert_eq!(eval(&mut vm, "E_ALL"), "30719");
        assert_eq!(eval(&mut vm, "E_ALL&~E_DEPRECATED"), "22527");
        assert_eq!(eval(&mut vm, "1|2&4"), "0"); // one level, folds left
        assert_eq!(eval(&mut vm, "E_ALL E_ERROR"), "30719 1");
        assert_eq!(eval(&mut vm, "E_ALL.foo"), "E_ALL.foo"); // not a name
        assert_eq!(eval(&mut vm, "FOO_BAR"), "FOO_BAR"); // undefined
        assert_eq!(eval(&mut vm, "090"), "090"); // TC_NUMBER stays text
        assert_eq!(eval(&mut vm, "true"), "1");
        assert_eq!(eval(&mut vm, "off"), "");
        assert_eq!(eval(&mut vm, "\"E_ALL\""), "E_ALL"); // quoted: no lookup
        // ST_VALUE comment rule: ';' ends the value unless quoted
        assert_eq!(eval(&mut vm, "UTC;"), "UTC");
        assert_eq!(eval(&mut vm, "UTC ; x"), "UTC");
        assert_eq!(eval(&mut vm, "\"UTC;\""), "UTC;");
        assert_eq!(eval(&mut vm, "E_ALL;x"), "30719");
    }
}
