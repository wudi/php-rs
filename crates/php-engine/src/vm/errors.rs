//! Errors and exceptions (`error`, `php_error_cb`, `exceptions.c`,
//! `fetch_debug_backtrace`).

use crate::array::ArrayHandle;
use std::rc::Rc;

use super::{Vm, fflags};
use crate::array::{ArraySnapshot, Key, ZArray};
use crate::class::ClassEntry;
use crate::object::ZObj;
use crate::zval::{ZStr, Zval};

#[allow(non_snake_case)]
pub mod E {
    pub const ERROR: i64 = 1;
    pub const WARNING: i64 = 2;
    pub const PARSE: i64 = 4;
    pub const NOTICE: i64 = 8;
    pub const CORE_ERROR: i64 = 16;
    pub const CORE_WARNING: i64 = 32;
    pub const COMPILE_ERROR: i64 = 64;
    pub const COMPILE_WARNING: i64 = 128;
    pub const USER_ERROR: i64 = 256;
    pub const USER_WARNING: i64 = 512;
    pub const USER_NOTICE: i64 = 1024;
    pub const STRICT: i64 = 2048;
    pub const RECOVERABLE_ERROR: i64 = 4096;
    pub const DEPRECATED: i64 = 8192;
    pub const USER_DEPRECATED: i64 = 16384;
    pub const ALL: i64 = 30719;
    /// `E_DONT_BAIL`: report the error but let the request carry on. php-src
    /// passes it for an ini handler's failure during module startup
    /// (`register_ini_entries_ex`), which runs before
    /// `module_initialized` is true (main.c:1544), so `php_error_cb` does not
    /// bail out and the script still runs. The exit status is still 255.
    pub const DONT_BAIL: i64 = 32768;
    pub const FATAL: i64 =
        ERROR | CORE_ERROR | COMPILE_ERROR | USER_ERROR | RECOVERABLE_ERROR | PARSE;
}

pub fn error_type_str(t: i64) -> &'static str {
    match t {
        E::ERROR | E::CORE_ERROR | E::COMPILE_ERROR | E::USER_ERROR => "Fatal error",
        E::RECOVERABLE_ERROR => "Recoverable fatal error",
        E::WARNING | E::CORE_WARNING | E::COMPILE_WARNING | E::USER_WARNING => "Warning",
        E::PARSE => "Parse error",
        E::NOTICE | E::USER_NOTICE => "Notice",
        E::DEPRECATED | E::USER_DEPRECATED => "Deprecated",
        _ => "Unknown error",
    }
}

/// Exception property slots in the declaration order of Exception and Error.
pub const EX_MESSAGE: usize = 0;
pub const EX_STRING: usize = 1;
pub const EX_CODE: usize = 2;
pub const EX_FILE: usize = 3;
pub const EX_LINE: usize = 4;
pub const EX_TRACE: usize = 5;
pub const EX_PREVIOUS: usize = 6;

pub fn ex_prop(o: &ZObj, slot: usize) -> Zval {
    o.props
        .borrow()
        .get(slot)
        .map(|v| v.deref())
        .unwrap_or(Zval::Null)
}

pub fn set_ex_prop(o: &ZObj, slot: usize, v: Zval) {
    let mut p = o.props.borrow_mut();
    if slot < p.len() {
        p[slot] = v;
    }
}

/// `sodium_remove_param_values_from_backtrace` (libsodium.c:125): replace
/// every frame's `args` with an empty array.
fn clear_trace_args(o: &ZObj) {
    let mut p = o.props.borrow_mut();
    let Some(Zval::Arr(trace)) = p.get_mut(EX_TRACE) else {
        return;
    };
    let trace = ArrayHandle::make_mut(trace);
    for position in 0..trace.used() {
        let displaced = trace.update_entry_at(position, |_, frame| {
            if let Zval::Arr(f) = frame {
                let f = ArrayHandle::make_mut(f);
                if let Some(position) = f.find_str_pos(b"args") {
                    return Some(f.replace_at(position, Zval::new_arr()));
                }
            }
            None
        });
        drop(displaced);
    }
}

/// `exception_set_previous`: append `prev` at the end of `ex`'s chain,
/// unless that would close a cycle (`ex` already reachable from `prev`), in
/// which case `prev` is dropped. A cycle here is what made a `finally` that
/// rethrows the in-flight exception render forever (bug70944).
pub fn set_previous(ex: &ZObj, prev: &ZObj) {
    if ZObj::ptr_eq(ex, prev)
        || prev.flags() & crate::object::oflags::EXIT_EXCEPTION != 0
        || ex.flags() & crate::object::oflags::EXIT_EXCEPTION != 0
    {
        return;
    }
    let mut cur = ex.clone();
    // PHP's do-while has no bound; a chain a user built by hand (reflection
    // on `previous`) can still be cyclic, so keep a guard.
    for _ in 0..10000 {
        // walk prev's ancestors: finding `cur` there means appending would
        // close a cycle, and PHP drops the whole added chain
        let mut ancestor = ex_prop(prev, EX_PREVIOUS);
        for _ in 0..10000 {
            let Zval::Obj(a) = ancestor else { break };
            if ZObj::ptr_eq(&a, &cur) {
                return;
            }
            ancestor = ex_prop(&a, EX_PREVIOUS);
        }
        match ex_prop(&cur, EX_PREVIOUS) {
            Zval::Obj(p) => {
                if ZObj::ptr_eq(&p, prev) {
                    return;
                }
                cur = p;
            }
            _ => {
                set_ex_prop(&cur, EX_PREVIOUS, Zval::Obj(prev.clone()));
                return;
            }
        }
    }
}

impl Vm<'_> {
    /// `error`: raise a non-exception diagnostic at the current location.
    pub fn error(&mut self, level: i64, msg: impl AsRef<str>) {
        let (file, line) = self.current_location();
        // get_filename_lineno: get_executed_filename_ex() returning NULL
        // reports "Unknown", not the "[no active file]" of the public API
        let file = if file.as_bytes() == b"[no active file]" {
            ZStr::from("Unknown")
        } else {
            file
        };
        self.error_at(level, msg.as_ref(), file, line);
    }

    pub fn warn(&mut self, msg: impl AsRef<str>) {
        self.error(E::WARNING, msg)
    }
    /// `error` with a message that is not valid UTF-8 (a filename or
    /// table name echoed back from the caller).
    pub fn error_bytes(&mut self, level: i64, msg: &[u8]) {
        let (file, line) = self.current_location();
        let file = if file.as_bytes() == b"[no active file]" {
            ZStr::from("Unknown")
        } else {
            file
        };
        self.error_at_bytes(level, msg, file, line);
    }
    pub fn notice(&mut self, msg: impl AsRef<str>) {
        self.error(E::NOTICE, msg)
    }
    pub fn deprecated(&mut self, msg: impl AsRef<str>) {
        self.error(E::DEPRECATED, msg)
    }

    /// `php_error_docref` with an explicit origin (`include(<file>)`), html
    /// escaping applied per main.c's `php_verror`.
    pub fn docref_error_at(&mut self, level: i64, origin: &str, msg: &[u8], file: ZStr, line: u32) {
        let root = self
            .ini
            .get(b"docref_root".as_slice())
            .map(|v| v.to_string_lossy())
            .unwrap_or_default();
        let mut m = Vec::new();
        if self.ini_on(b"html_errors") && !root.is_empty() {
            // docref is the function name with `_` -> `-`, lowercased
            let func = origin.split('(').next().unwrap_or("");
            let docref = format!("function.{}", func.to_ascii_lowercase().replace('_', "-"));
            let ext = self
                .ini
                .get(b"docref_ext".as_slice())
                .map(|v| v.to_string_lossy())
                .unwrap_or_default();
            m.extend_from_slice(
                crate::builtins::html::escape_html_compat(self, origin.as_bytes()).as_slice(),
            );
            m.extend_from_slice(
                format!(" [<a href='{root}{docref}{ext}'>{docref}{ext}</a>]: ").as_bytes(),
            );
            m.extend_from_slice(&crate::builtins::html::escape_html_compat(self, msg));
        } else {
            m.extend_from_slice(origin.as_bytes());
            m.extend_from_slice(b": ");
            m.extend_from_slice(msg);
        }
        self.error_at_bytes(level, &m, file, line);
    }

    /// `php_error_docref(NULL, ...)` for the running function: adds the
    /// `name(): ` prefix and, under `html_errors` with `docref_root` set, the
    /// documentation link (main.c's `php_verror`).
    pub fn docref_warning(&mut self, func: &str, msg: &[u8]) {
        self.docref_message(E::WARNING, func, msg)
    }

    /// The same, at another level (`php_error_docref(NULL, E_DEPRECATED, ...)`).
    pub fn docref_message(&mut self, level: i64, func: &str, msg: &[u8]) {
        self.docref_message_with_ref(level, func, None, msg)
    }

    pub(crate) fn docref_message_with_ref(
        &mut self,
        level: i64,
        func: &str,
        docref: Option<&str>,
        msg: &[u8],
    ) {
        let origin = format!("{func}()");
        let mut m = origin.clone().into_bytes();
        m.extend_from_slice(b": ");
        m.extend_from_slice(msg);
        let root = self
            .ini
            .get(b"docref_root".as_slice())
            .map(|v| v.to_string_lossy())
            .unwrap_or_default();
        if self.ini_on(b"html_errors") && !root.is_empty() {
            // "function.require_once" -> "function.require-once", lowercased
            let docref = docref.map_or_else(
                || format!("function.{}", func.to_ascii_lowercase().replace('_', "-")),
                str::to_owned,
            );
            let ext = self
                .ini
                .get(b"docref_ext".as_slice())
                .map(|v| v.to_string_lossy())
                .unwrap_or_default();
            let mut linked =
                format!("{origin} [<a href='{root}{docref}{ext}'>{docref}{ext}</a>]: ")
                    .into_bytes();
            linked.extend_from_slice(msg);
            m = linked;
        }
        self.error(level, String::from_utf8_lossy(&m));
    }

    pub fn error_at(&mut self, level: i64, msg: &str, file: ZStr, line: u32) {
        self.error_at_bytes(level, msg.as_bytes(), file, line)
    }

    /// `fatal_error_backtraces` is on unless explicitly disabled.
    pub fn fatal_traces(&self) -> bool {
        self.ini
            .get(b"fatal_error_backtraces".as_slice())
            .is_none_or(|v| {
                !matches!(
                    v.as_bytes(),
                    b"" | b"0" | b"off" | b"Off" | b"false" | b"no"
                )
            })
    }

    pub fn error_at_bytes(&mut self, level: i64, msg: &[u8], file: ZStr, line: u32) {
        self.error_at_bytes_ex(level, msg, file, line, false)
    }

    /// `error_at_bytes` with the `E_DONT_BAIL` form: the message is reported
    /// (and the exit status set) but the request keeps running.
    pub fn error_at_bytes_dont_bail(&mut self, level: i64, msg: &[u8], file: ZStr, line: u32) {
        self.error_at_bytes_ex(level, msg, file, line, true)
    }

    pub(crate) fn with_bypass_error_handler<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let prev = self.bypass_error_handler;
        self.bypass_error_handler = true;
        let out = f(self);
        self.bypass_error_handler = prev;
        out
    }

    pub(crate) fn with_recorded_errors<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let started = self.begin_record_errors();
        let out = f(self);
        if started {
            if self.bailout {
                self.recording_errors = None;
            } else {
                self.end_record_errors();
            }
        }
        out
    }

    pub(crate) fn begin_record_errors(&mut self) -> bool {
        if self.recording_errors.is_some() {
            return false;
        }
        self.recording_errors = Some(Vec::new());
        true
    }

    pub(crate) fn end_record_errors(&mut self) {
        let Some(recorded) = self.recording_errors.take() else {
            return;
        };
        for (level, msg, file, line) in recorded {
            self.error_at_bytes(level, &msg, file, line);
            if self.bailout || self.exception.is_some() {
                break;
            }
        }
    }

    fn error_at_bytes_ex(
        &mut self,
        level: i64,
        msg: &[u8],
        file: ZStr,
        line: u32,
        dont_bail: bool,
    ) {
        if self.bailout {
            return;
        }
        crate::metrics::record_error(level);
        if self.ext.opcache.preload_linking && level == E::COMPILE_ERROR {
            if self.ext.opcache.preload_link_error.is_none() {
                self.ext.opcache.preload_link_error =
                    Some((String::from_utf8_lossy(msg).into_owned(), file, line));
            }
            return;
        }
        // EH_THROW (main.c:1368): only warnings become exceptions, and only
        // when nothing is pending. Fatal errors are still reported.
        if let Some(class) = self.error_throw
            && level & (E::WARNING | E::CORE_WARNING | E::COMPILE_WARNING | E::USER_WARNING) != 0
        {
            if self.exception.is_none() {
                let o = self.new_exception(class, msg, 0);
                self.throw(o);
            }
            return;
        }
        let is_fatal = level & E::FATAL != 0;
        if !is_fatal && let Some(recorded) = &mut self.recording_errors {
            recorded.push((level, msg.to_vec(), file, line));
            return;
        }
        if is_fatal && let Some(recorded) = self.recording_errors.take() {
            self.with_bypass_error_handler(|vm| {
                for (rlevel, rmsg, rfile, rline) in recorded {
                    vm.error_at_bytes_ex(rlevel, &rmsg, rfile, rline, false);
                }
            });
        }
        // a pending exception is reported first on fatal errors
        if is_fatal && self.exception.is_some() {
            self.uncaught_exception_with(E::WARNING);
        }
        // fatal_error_backtraces=0 (run-tests' default) omits the trace
        let traces = self.fatal_traces();
        // `exception_error` reports a ParseError/CompileError through
        // `error_cb` directly, so it never carries a backtrace
        let backtrace = if is_fatal && level != E::PARSE && traces {
            Some(self.backtrace_string())
        } else {
            None
        };
        // user error handler
        let handler = self.error_handlers.last().cloned();
        let user_handles = if self.bypass_error_handler {
            false
        } else {
            match &handler {
                Some((h, mask)) => {
                    !h.is_null()
                        && mask & level != 0
                        && !matches!(
                            level,
                            E::ERROR
                                | E::PARSE
                                | E::CORE_ERROR
                                | E::CORE_WARNING
                                | E::COMPILE_ERROR
                                | E::COMPILE_WARNING
                        )
                }
                None => false,
            }
        };
        if user_handles {
            let (h, _) = handler.unwrap();
            // the handler is disabled while it runs (EG(user_error_handler) = UNDEF)
            let saved = self.error_handlers.pop();
            self.in_error_handler += 1;
            let args = vec![
                Zval::Long(level),
                Zval::Str(ZStr::from_slice(msg)),
                Zval::Str(file.clone()),
                Zval::Long(line as i64),
            ];
            self.error_handler_call = true;
            let r = self.call_value(&h, args);
            self.error_handler_call = false;
            self.in_error_handler -= 1;
            if let Some(s) = saved {
                self.error_handlers.push(s);
            }
            match r {
                Some(Zval::Bool(false)) => {}
                Some(_) => return,
                None => {
                    if self.exception.is_some() || self.bailout || self.exiting {
                        return;
                    }
                }
            }
        }
        // php_error_cb suppresses a repeated message before replacing
        // PG(last_error_*). Unless ignore_repeated_source is enabled, both
        // location fields are part of the repetition key.
        let display = !self.ini_on(b"ignore_repeated_errors")
            || self
                .last_error
                .as_ref()
                .is_none_or(|(_, last, last_file, last_line)| {
                    last.as_bytes() != msg
                        || (!self.ini_on(b"ignore_repeated_source")
                            && (*last_line != line || last_file.as_bytes() != file.as_bytes()))
                });
        if display {
            self.last_error = Some((
                level,
                String::from_utf8_lossy(msg).into_owned(),
                file.clone(),
                line,
            ));
            // EG(last_fatal_error_backtrace): error_get_last() reports it
            self.last_fatal_trace = if is_fatal && traces {
                Some(self.debug_backtrace(0, false, false))
            } else {
                None
            };
        }
        let unknown = file.is_empty();
        let file = if unknown { &b"Unknown"[..] } else { &file };
        // php_error_cb logs before it displays
        if display
            && self.ini_on(b"log_errors")
            && (self.error_reporting & level != 0 || level & (E::CORE_ERROR | E::CORE_WARNING) != 0)
        {
            let mut m = format!("PHP {}:  ", error_type_str(level)).into_bytes();
            m.extend_from_slice(msg);
            m.extend_from_slice(b" in ");
            m.extend_from_slice(file);
            m.extend_from_slice(format!(" on line {line}").as_bytes());
            if let Some(bt) = &backtrace
                && !bt.is_empty()
            {
                m.extend_from_slice(b"\nStack trace:\n");
                m.extend_from_slice(bt.as_bytes());
            }
            self.log_err(&m);
        }
        #[cfg(feature = "ext-soap")]
        let soap_suppress = self.ext.soap_error_handler;
        #[cfg(not(feature = "ext-soap"))]
        let soap_suppress = false;
        if display
            && (self.error_reporting & level != 0 || level & (E::CORE_ERROR | E::CORE_WARNING) != 0)
            && self.ini_on(b"display_errors")
            && !soap_suppress
        {
            let mut s = Vec::new();
            // PHP 8.4 output handlers (default: the CLI's) also format warnings
            if self.ini_on(b"html_errors") {
                // main.c:1482: only E_ERROR and E_PARSE messages are escaped
                s.extend_from_slice(b"<br />\n<b>");
                s.extend_from_slice(error_type_str(level).as_bytes());
                s.extend_from_slice(b"</b>:  ");
                if level == E::ERROR || level == E::PARSE {
                    s.extend_from_slice(&crate::builtins::html::escape_html_compat(self, msg));
                } else {
                    s.extend_from_slice(msg);
                }
                s.extend_from_slice(b" in <b>");
                s.extend_from_slice(file);
                s.extend_from_slice(format!("</b> on line <b>{line}</b><br />").as_bytes());
            } else {
                s.push(b'\n');
                s.extend_from_slice(error_type_str(level).as_bytes());
                s.extend_from_slice(b": ");
                s.extend_from_slice(msg);
                s.extend_from_slice(b" in ");
                s.extend_from_slice(file);
                s.extend_from_slice(format!(" on line {line}").as_bytes());
            }
            if let Some(bt) = &backtrace {
                s.extend_from_slice(b"\nStack trace:\n");
                s.extend_from_slice(bt.as_bytes());
            }
            s.push(b'\n');
            self.echo_bytes(&s);
        }
        if is_fatal {
            // php_error_cb: a hidden fatal still fails the request
            if !self.ini_on(b"display_errors") && !self.headers_sent && self.response_code <= 200 {
                self.status_line = Some(b"HTTP/1.0 500 Internal Server Error".to_vec());
            }
            // E_DONT_BAIL (main.c:1572): main.c only bails out once
            // module_initialized is set, and a startup ini handler runs before
            // that, so the error is reported and the script still executes
            self.exit_status = 255;
            if !dont_bail {
                self.bailout = true;
                self.exiting = true;
                self.exception = None;
            }
        }
    }

    /// `php_log_err_with_severity` (main.c:922): the `error_log` file gets a
    /// `[d-M-Y H:i:s e] ` prefix, else the CLI writes to stderr.
    pub fn log_err(&mut self, msg: &[u8]) {
        let path = self.ini.get(b"error_log".as_slice()).cloned();
        match path {
            Some(p) if !p.is_empty() => {
                let stamp = crate::builtins::datetime::format_local(
                    b"d-M-Y H:i:s e",
                    crate::builtins::datetime::now_secs(),
                    &self.ext.date_timezone,
                );
                let mut line = Vec::new();
                line.push(b'[');
                line.extend_from_slice(&stamp);
                line.extend_from_slice(b"] ");
                line.extend_from_slice(msg);
                line.push(b'\n');
                // VCWD_OPEN_MODE with the `error_log_mode` ini (0644 default,
                // clamped to 1..=0777)
                let mut mode = match self.ini.get(b"error_log_mode".as_slice()) {
                    Some(m) => crate::builtins::errfuncs::parse_quantity(m.as_bytes()).0,
                    None => 0o644,
                };
                if !(1..=0o777).contains(&mode) {
                    mode = 0o644;
                }
                let mut options = std::fs::OpenOptions::new();
                options.create(true).append(true);
                let mut f = match crate::platform::open_with_mode(
                    &mut options,
                    crate::builtins::fs::os_path(&p),
                    mode as u32,
                ) {
                    Ok(f) => f,
                    Err(_) => return,
                };
                use std::io::Write;
                let _ = f.write_all(&line);
            }
            _ => {
                if self.sapi_name == "fpm-fcgi"
                    && let Some(pipe) = &self.fpm_pipe
                {
                    // `sapi_cgi_log_fastcgi`: the first message of the
                    // request is raw; later ones are joined with "; ".
                    crate::builtins::errfuncs::fpm_pipe_external_joined(pipe, msg);
                }
                let mut line = msg.to_vec();
                line.push(b'\n');
                super::output::stderr_write(&line);
            }
        }
    }

    /// Stop the request after a fatal error.
    pub fn fatal_bailout(&mut self) {
        self.exit_status = 255;
        self.bailout = true;
        self.exiting = true;
        self.exception = None;
    }

    /// `php_output_lock_error(op)`: any buffer operation from inside an
    /// output handler is fatal (main/output.c:768).
    pub fn ob_lock_error(&mut self, fname: &str) -> bool {
        if !self.ob_running {
            return false;
        }
        // php_output_deactivate() drops every buffer, clears OG(running) and
        // OG(ACTIVATED), so the handler's own output goes straight out and a
        // later ob_start() cannot create a buffer any more
        // Clear the lock before freeing. `php_output_deactivate` drops
        // OG(running) first (main/output.c:185), so a destructor that calls
        // back into output throws "Unable to start output handler" instead of
        // taking this path again (gh20906).
        self.ob_running = false;
        self.output_activated = false;
        self.ob.clear();
        // The handler frame holds the callback PHP only borrows. Dropping it
        // frees captured variables (gh20906) and an invokable object's last
        // reference (gh20352). `$this` stays so the fatal's trace still prints
        // `->`. Destructors are only queued by Drop, and the fatal below sets
        // bailout, so they have to run now.
        if let Some(idx) = self.ob_handler_frame {
            let closure = self.frames.get_mut(idx).and_then(|f| {
                f.ensure_owned_func();
                f.closure.take()
            });
            drop(closure);
            let this = self.frames.get(idx).and_then(|f| f.this.clone());
            if let Some(o) = &this
                && o.refcount() <= 3
                && o.flags() & crate::object::oflags::DESTRUCTOR_CALLED == 0
                && o.ce().magic.dtor.is_some()
            {
                o.set_flag(crate::object::oflags::DESTRUCTOR_CALLED);
                self.call_destructor_now(o);
            }
            if !self.bailout {
                self.run_dtors();
            }
        }
        self.fatal_at(
            &format!("{fname}(): Cannot use output buffering in output buffering display handlers"),
            self.current_location().0,
            self.current_location().1,
        );
        true
    }

    /// Raise a compile-time/fatal error at an explicit location.
    pub fn fatal_at(&mut self, msg: &str, file: ZStr, line: u32) {
        self.error_at(E::COMPILE_ERROR, msg, file, line);
    }

    // ---- exceptions ------------------------------------------------------------------------

    /// Instantiate a builtin Throwable class with a message (no constructor call).
    pub fn new_exception(&mut self, class: &[u8], msg: &[u8], code: i64) -> ZObj {
        let ce = self
            .find_class_noload(class)
            .unwrap_or_else(|| panic!("missing builtin class {}", String::from_utf8_lossy(class)));
        let o = self.instantiate_raw(&ce);
        self.init_exception_object(&o);
        set_ex_prop(&o, EX_MESSAGE, Zval::Str(ZStr::from_slice(msg)));
        if code != 0 {
            set_ex_prop(&o, EX_CODE, Zval::Long(code));
        }
        // ext/sodium drops every frame's argument values: its create_object
        // hook does it for SodiumException (libsodium.c:142), and each
        // PHP_FUNCTION does it after a ZPP failure (libsodium.c:198).
        if class == b"SodiumException"
            || self.frames.last().is_some_and(|f| {
                f.flags & fflags::INTERNAL != 0 && f.func.name.as_bytes().starts_with(b"sodium_")
            })
        {
            clear_trace_args(&o);
        }
        o
    }

    /// `default_exception_new`: file, line and trace at creation.
    pub fn init_exception_object(&mut self, o: &ZObj) {
        let (file, line) = self.current_location();
        // default_exception_new: `EG(exception_ignore_args) ? IGNORE_ARGS : 0`
        let ignore_args = self.ini_on(b"zend.exception_ignore_args");
        let trace = self.debug_backtrace(0, false, ignore_args);
        set_ex_prop(o, EX_FILE, Zval::Str(file));
        set_ex_prop(o, EX_LINE, Zval::Long(line as i64));
        set_ex_prop(o, EX_TRACE, Zval::arr(trace));
    }

    /// Throw an exception object (`throw_exception_internal`).
    pub fn throw(&mut self, ex: ZObj) {
        if self.unwind_exit_pending() {
            return;
        }
        crate::metrics::record_exception_thrown();
        if let Some(prev) = self.exception.take()
            && !ZObj::ptr_eq(&prev, &ex)
        {
            set_previous(&ex, &prev);
        }
        self.exception = Some(ex);
    }

    pub(crate) fn throw_unwind_exit(&mut self) {
        if self.exception.is_none() && !self.bailout {
            // The internal unwind marker has no trace that could retain PHP arguments.
            let exit = self.new_stdclass();
            exit.set_flag(crate::object::oflags::UNWIND_EXIT);
            self.exception = Some(exit);
        }
    }

    pub(crate) fn unwind_exit_pending(&self) -> bool {
        self.exception
            .as_ref()
            .is_some_and(|ex| ex.flags() & crate::object::oflags::UNWIND_EXIT != 0)
    }

    /// A PHP exit pending on the stack or a request stop from an internal handler.
    pub fn is_exiting(&self) -> bool {
        self.exiting || self.unwind_exit_pending()
    }

    /// A parameter error raised from an internal handler belongs to the call
    /// boundary, before that handler's execute frame exists.
    pub fn drop_exception_top_trace_frame(&mut self) {
        let Some(ex) = &self.exception else { return };
        let mut props = ex.props.borrow_mut();
        let Some(Zval::Arr(trace)) = props.get_mut(EX_TRACE) else {
            return;
        };
        let trace = ArrayHandle::make_mut(trace);
        if !trace.is_empty() {
            trace.remove_at(0);
        }
    }

    /// Throw a new instance of a builtin exception class.
    pub fn throw_error(&mut self, class: &str, msg: impl AsRef<str>) {
        if self.bailout {
            return;
        }
        let o = self.new_exception(class.as_bytes(), msg.as_ref().as_bytes(), 0);
        self.throw(o);
    }

    pub fn throw_error_bytes(&mut self, class: &str, msg: &[u8]) {
        if self.bailout {
            return;
        }
        let o = self.new_exception(class.as_bytes(), msg, 0);
        self.throw(o);
    }

    pub fn type_error(&mut self, msg: impl AsRef<str>) {
        self.throw_error("TypeError", msg)
    }
    pub fn value_error(&mut self, msg: impl AsRef<str>) {
        self.throw_error("ValueError", msg)
    }
    /// `type_error` for a message that is not valid UTF-8.
    pub fn type_error_bytes(&mut self, msg: &[u8]) {
        self.throw_error_bytes("TypeError", msg)
    }
    /// `value_error` for a message that is not valid UTF-8.
    pub fn value_error_bytes(&mut self, msg: &[u8]) {
        self.throw_error_bytes("ValueError", msg)
    }
    pub fn plain_error(&mut self, msg: impl AsRef<str>) {
        self.throw_error("Error", msg)
    }

    /// `exception_uncaught_error`: turn the pending exception into an
    /// `E_ERROR` whose message is `"{prefix}: Uncaught {exception}"`.
    pub fn exception_uncaught_error(&mut self, prefix: &str) {
        let Some(ex) = self.exception.take() else {
            return;
        };
        // `zval_get_string` on the exception object: prefer a cached
        // `__toString` result, else call it (same path as uncaught reporting).
        let cached = ex_prop(&ex, EX_STRING);
        let str_val = if let Zval::Str(s) = &cached {
            if !s.is_empty() {
                s.to_vec()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        let str_val = if str_val.is_empty() {
            let saved_main = self.main_finished;
            self.main_finished = true;
            self.exc_handler_call = true;
            let s = self
                .call_method_by_name(&Zval::Obj(ex.clone()), b"__tostring", Vec::new())
                .map(|v| v.unref());
            self.exc_handler_call = false;
            self.main_finished = saved_main;
            // A __toString that throws replaces the original; report that one.
            if self.exception.is_some() {
                self.uncaught_exception();
                return;
            }
            match s {
                Some(Zval::Str(s)) => {
                    set_ex_prop(&ex, EX_STRING, Zval::Str(s.clone()));
                    s.to_vec()
                }
                _ => self.zval_to_bytes_silent(&ex_prop(&ex, EX_STRING)),
            }
        } else {
            str_val
        };
        let mut msg = prefix.as_bytes().to_vec();
        msg.extend_from_slice(b": Uncaught ");
        msg.extend_from_slice(&str_val);
        let (file, line) = self.current_location();
        self.error_at_bytes(E::ERROR, &msg, file, line);
    }

    /// "%s(): Argument #%d (%s) %s" for the running builtin.
    pub fn arg_error(&mut self, class: &str, argno: usize, msg: &str) {
        let fname = self.current_function_name();
        let pname = self.current_param_name(argno);
        let m = format!("{fname}(): Argument #{argno}{pname} {msg}");
        self.throw_error(class, m);
    }

    pub fn arg_type_error(&mut self, argno: usize, msg: &str) {
        self.arg_error("TypeError", argno, msg)
    }
    pub fn arg_value_error(&mut self, argno: usize, msg: &str) {
        self.arg_error("ValueError", argno, msg)
    }

    /// Name of the innermost function for error messages ("Class::method" / "func").
    pub fn current_function_name(&self) -> String {
        match self.frames.last() {
            // an INI handler can run before the first frame exists
            Some(f) if f.is_user() && f.func.name.is_empty() => "main".to_string(),
            Some(f) => func_display_name(&f.func),
            None => String::new(),
        }
    }

    pub(crate) fn current_param_name(&self, argno: usize) -> String {
        let f = self.frames.last().unwrap();
        // variadic arguments have no individual arg_info, so no name
        match f.func.arg_name(argno) {
            Some(p) => format!(" (${})", p.to_string_lossy()),
            None => String::new(),
        }
    }

    // ---- backtraces ------------------------------------------------------------------------

    /// `fetch_debug_backtrace`. `skip` drops that many innermost frames.
    pub fn debug_backtrace(
        &mut self,
        skip: usize,
        provide_object: bool,
        ignore_args: bool,
    ) -> ZArray {
        #[cfg(feature = "vm-profile")]
        crate::vm_profile::count(|c| &c.trace_requests);
        #[cfg(not(target_os = "wasi"))]
        let lens = crate::builtins::fiber::splice_frames(self);
        let out = self.with_delegated_callers(|vm| {
            vm.debug_backtrace_inner(skip, provide_object, ignore_args)
        });
        #[cfg(not(target_os = "wasi"))]
        crate::builtins::fiber::unsplice_frames(self, lens);
        out
    }

    /// `fetch_debug_backtrace` over an explicit stack: `stack` replaces
    /// the live frames (ReflectionFiber / ReflectionGenerator).
    pub fn debug_backtrace_from(
        &mut self,
        stack: &[crate::vm::Frame],
        provide_object: bool,
        ignore_args: bool,
    ) -> ZArray {
        let saved = std::mem::take(&mut self.frames);
        let delegation = self.active_delegation.take();
        self.frames = crate::owned_vec::OwnedVec::from_exact_iter(stack.iter().cloned());
        let out = self.debug_backtrace_inner(0, provide_object, ignore_args);
        self.frames = saved;
        self.active_delegation = delegation;
        out
    }

    fn debug_backtrace_inner(
        &mut self,
        skip: usize,
        provide_object: bool,
        ignore_args: bool,
    ) -> ZArray {
        let mut out = ZArray::new();
        // builtin_functions.c:1930: the const-expression override adds a
        // fake frame for the point the evaluation was triggered from
        if let Some((ofile, oline)) = self.const_expr_loc.clone()
            && !self.const_expr_no_frame
        {
            let (file, line) = self.executed_location();
            if file != ofile || line != oline {
                let mut frame = ZArray::new();
                frame.set(Key::from("file"), Zval::Str(file));
                frame.set(Key::from("line"), Zval::Long(line as i64));
                frame.set(Key::from("function"), Zval::from("[constant expression]"));
                out.push(Zval::arr(frame));
            }
        }
        let n = self.frames.len();
        if n == 0 {
            return out;
        }
        let mut idx = n - 1;
        let mut skipped = 0;
        while skipped < skip && idx > 0 {
            idx -= 1;
            skipped += 1;
        }
        let mut include_filename: Option<ZStr> = None;
        loop {
            // redaction runs the value's constructor, so compute the args
            // before borrowing the frame for the rest of the iteration
            let args = if ignore_args {
                ZArray::new()
            } else {
                self.frame_args_redacted(idx)
            };
            let call_flags = self.frames[idx].flags;
            if call_flags & fflags::FIBER_ENTRY != 0 {
                if call_flags & fflags::FIBER_UNLINKED != 0 || idx == 0 {
                    break;
                }
                idx -= 1;
                continue;
            }
            let call = &self.frames[idx];
            // `-a`'s persistent shell scope is not a caller: PHP runs the
            // shell's eval code with prev_execute_data == NULL
            let mut pi = idx;
            let prev = loop {
                let Some(i) = pi.checked_sub(1) else {
                    break None;
                };
                pi = i;
                let p = &self.frames[i];
                // the delegation placeholder (`execute_fake`) has no func, so
                // the caller location comes from the frame it stands in for
                if p.flags & fflags::PLACEHOLDER != 0 {
                    continue;
                }
                break (p.flags & fflags::SHELL == 0).then_some(p);
            };
            if prev.is_none() && call.flags & fflags::MAIN != 0 {
                break;
            }
            let mut frame = ZArray::new();
            let mut filename: Option<ZStr> = None;
            // after the main script returned (shutdown), it is no longer a caller
            let main_done = self.main_finished;
            match prev {
                // `user_exception_handler` runs the handler from a fresh
                // top-level call frame, so the caller has no file/line
                _ if call.flags & fflags::EXC_HANDLER != 0 => {}
                Some(p) if p.is_user() && !(main_done && p.flags & fflags::MAIN != 0) => {
                    let file = p.oa().unwrap().filename.clone();
                    filename = Some(file.clone());
                    frame.set(Key::from("file"), Zval::Str(file));
                    frame.set(Key::from("line"), Zval::Long(p.line() as i64));
                }
                // the trampoline dummy frame reports its synthetic line
                Some(p) if p.flags & fflags::TRAMPOLINE != 0 => {
                    let file = p.oa().map(|oa| oa.filename.clone()).unwrap_or_default();
                    filename = Some(file.clone());
                    frame.set(Key::from("file"), Zval::Str(file));
                    frame.set(Key::from("line"), Zval::Long(p.call_line as i64));
                }
                _ => {}
            }
            let func = &call.func;
            // the trampoline dummy frame only carries the caller file/line
            if call.flags & fflags::TRAMPOLINE != 0 {
                if idx == 0 {
                    break;
                }
                idx -= 1;
                continue;
            }
            // A failed include() raises its warning before the included frame
            // exists, so the error handler's caller still sits on the
            // INCLUDE_OR_EVAL op. PHP repeats the callback frame as an
            // `include()` pseudo frame for it (fake_frame in
            // fetch_debug_backtrace) -- but only for a
            // CALL_TOP_FUNCTION frame, never for an include/eval frame.
            let is_pseudo = call.flags & (fflags::INCLUDE | fflags::EVAL | fflags::MAIN) != 0;
            // fetch_debug_backtrace fakes the include() frame only when
            // the caller is the op that is still running. After the main
            // script returned (shutdown), its leftover frame is no caller.
            let fake_kind = if call.flags & fflags::NESTED != 0
                && !is_pseudo
                && !(main_done && prev.is_some_and(|p| p.flags & fflags::MAIN != 0))
            {
                prev.and_then(Self::include_kind_at)
            } else {
                None
            };
            let mut fake_frame: Option<Zval> = None;
            if !is_pseudo {
                frame.set(Key::from("function"), Zval::Str(func_trace_name(func)));
                if let Some(this) = &call.this {
                    let cname = match func.scope {
                        Some(id) => crate::class::class_by_id(id).name.clone(),
                        None => this.class_name().clone(),
                    };
                    frame.set(Key::from("class"), Zval::Str(cname));
                    if provide_object {
                        frame.set(Key::from("object"), Zval::Obj(this.clone()));
                    }
                    frame.set(Key::from("type"), Zval::from("->"));
                } else if let Some(id) = func.scope {
                    frame.set(
                        Key::from("class"),
                        Zval::Str(crate::class::class_by_id(id).name.clone()),
                    );
                    frame.set(Key::from("type"), Zval::from("::"));
                }
                if !ignore_args {
                    frame.set(Key::from("args"), Zval::arr(args.clone()));
                }
            } else {
                // no caller at all: the eval is the top of the stack and PHP
                // never names it, only the frames it called
                let kind = if prev.is_none() {
                    None
                } else if call.flags & fflags::EVAL != 0 {
                    Some("eval")
                } else if call.flags & fflags::INCLUDE != 0 {
                    // the include kind is recorded on the including op
                    prev.and_then(|p| {
                        p.oa().and_then(|oa| {
                            oa.ops
                                .get((p.ip as usize).saturating_sub(1))
                                .map(|op| match op.ext {
                                    1 => "include",
                                    2 => "include_once",
                                    3 => "require",
                                    4 => "require_once",
                                    _ => "include",
                                })
                        })
                    })
                } else {
                    None
                };
                match kind {
                    Some("eval") => {
                        frame.set(Key::from("function"), Zval::from("eval"));
                    }
                    Some(k) => {
                        if let Some(f) = &include_filename {
                            frame.set(
                                Key::from("args"),
                                Zval::arr(ZArray::from_list(vec![Zval::Str(f.clone())])),
                            );
                        }
                        frame.set(Key::from("function"), Zval::from(k));
                    }
                    None => {
                        if idx == 0 {
                            break;
                        }
                        idx -= 1;
                        continue;
                    }
                }
            }
            if let Some(kind) = fake_kind {
                // the duplicate frame carries the same file/line and, when the
                // caller's file is known, the include() argument
                let mut fake = ZArray::new();
                if let Some(f) = frame
                    .query_str(b"file", |value| match value {
                        Zval::Str(f) => Some(f.clone()),
                        _ => None,
                    })
                    .flatten()
                {
                    fake.set(Key::from("file"), Zval::Str(f));
                }
                if let Some(l) = frame
                    .query_str(b"line", |value| match value {
                        Zval::Long(l) => Some(*l),
                        _ => None,
                    })
                    .flatten()
                {
                    fake.set(Key::from("line"), Zval::Long(l));
                }
                if let Some(f) = &include_filename {
                    fake.set(
                        Key::from("args"),
                        Zval::arr(ZArray::from_list(vec![Zval::Str(f.clone())])),
                    );
                }
                fake.set(Key::from("function"), Zval::from(kind));
                fake_frame = Some(Zval::arr(fake));
            }
            out.push(Zval::arr(frame));
            if let Some(f) = fake_frame {
                out.push(f);
            }
            // fetch_debug_backtrace: the next pseudo include() frame's
            // argument is the file this frame was called from
            include_filename = filename;
            if idx == 0 {
                break;
            }
            idx -= 1;
        }
        out
    }

    /// The include pseudo-function name for a frame whose current op is
    /// INCLUDE_OR_EVAL (`fetch_debug_backtrace`'s include_kind switch).
    fn include_kind_at(f: &crate::vm::Frame) -> Option<&'static str> {
        let oa = f.oa()?;
        let op = oa.ops.get((f.ip as usize).saturating_sub(1))?;
        if op.code != crate::opcode::Opcode::IncludeOrEval {
            return None;
        }
        Some(match op.ext {
            1 => "include",
            2 => "include_once",
            3 => "require",
            4 => "require_once",
            // EVAL: the pseudo frame is not named
            _ => return None,
        })
    }

    /// Arguments passed to frame `idx` (`debug_backtrace_get_args`).
    /// `frame_args` with `#[\SensitiveParameter]` parameters wrapped in
    /// SensitiveParameterValue, as `fetch_debug_backtrace` does.
    fn frame_args_redacted(&mut self, idx: usize) -> ZArray {
        let mut a = self.frame_args(idx);
        let func = self.frames[idx].func_ref();
        if func.params.iter().all(|p| p.attrs.is_empty()) {
            return a;
        }
        let Some(ce) = self.find_class(b"SensitiveParameterValue") else {
            return a;
        };
        let sensitive_at = |i: usize| {
            func.params.get(i).is_some_and(|p| {
                p.attrs
                    .iter()
                    .any(|x| x.name.eq_ignore_ascii_case(b"SensitiveParameter"))
            })
        };
        // A sensitive variadic covers every later positional argument and
        // every extra named argument (`debug_backtrace_get_args`).
        let variadic_at = func
            .is_variadic()
            .then(|| func.params.len().saturating_sub(1))
            .filter(|&i| sensitive_at(i));
        let keys: ArraySnapshot<Key> = a.map_entries_owned(|key, _| key.clone());
        for k in keys {
            let redact = match &k {
                Key::Int(i) if *i >= 0 => {
                    let i = *i as usize;
                    sensitive_at(i) || variadic_at.is_some_and(|v| i >= v)
                }
                Key::Str(_) => variadic_at.is_some(),
                Key::Int(_) => false,
            };
            if !redact {
                continue;
            }
            let Some(v) = a.query(&k, Zval::clone) else {
                continue;
            };
            // Initialize the readonly slot directly to avoid re-entering trace
            // construction through the constructor.
            let o = self.instantiate_raw(&ce);
            if let Some(slot) = o.props.borrow_mut().first_mut() {
                *slot = v;
            }
            a.set(k, Zval::Obj(o));
        }
        a
    }

    pub fn frame_args(&self, idx: usize) -> ZArray {
        let mut a = self.frame_args_positional(idx);
        // Extra named params live outside CALL_NUM_ARGS; only a
        // debug trace shows them, and only for a variadic function.
        let f = &self.frames[idx];
        if f.func.is_variadic()
            && let Some(named) = f.named_extra()
        {
            for (k, v) in named.iter() {
                a.set(k.clone(), v.deref());
            }
        }
        a
    }

    /// The positional arguments only (`CALL_NUM_ARGS`), as
    /// `func_get_args` and `func_get_arg` see them.
    pub fn frame_args_positional(&self, idx: usize) -> ZArray {
        let f = &self.frames[idx];
        let mut a = ZArray::new();
        if !f.is_user() {
            // `debug_backtrace_get_args` walks CALL_NUM_ARGS — the count
            // actually passed — not the default-filled args array
            let Some(args) = f.args() else { return a };
            let count = (f.num_args as usize).min(args.len());
            for i in 0..count {
                let argument = || args.at(i).deref();
                #[cfg(all(unix, feature = "ext-ev"))]
                let value = f
                    .slots
                    .get(i)
                    .filter(|value| !value.is_undef())
                    .map_or_else(argument, Zval::deref);
                #[cfg(not(all(unix, feature = "ext-ev")))]
                let value = argument();
                // A named argument can leave an earlier slot undefined if
                // validation throws before filling in the defaults.
                a.push(if value.is_undef() { Zval::Null } else { value });
            }
            return a;
        }
        let nparams = f.func.num_params();
        let n = f.num_args as usize;
        for i in 0..n.min(nparams) {
            let v = f.slots.get(i).cloned().unwrap_or(Zval::Undef);
            // args are dereferenced (`debug_backtrace_get_args`, func_get_args)
            a.push(if v.is_undef() { Zval::Null } else { v.deref() });
        }
        if f.flags & fflags::EXTRA_SCALAR != 0 {
            a.push(f.slots.last().unwrap().clone());
        } else if f.func.is_variadic() || n > nparams {
            for v in f.args().into_iter().flatten() {
                a.push(v.deref());
            }
        }
        a
    }

    /// The current backtrace formatted like `Exception::getTraceAsString`.
    pub fn backtrace_string(&mut self) -> String {
        // error_cb: a fatal's stack uses EG(exception_ignore_args)
        let ignore = self.ini_on(b"zend.exception_ignore_args");
        let mut bt = self.debug_backtrace(0, false, ignore);
        // handle_delayed_oom throws an unwind exit: the VM discards the
        // userland frames below the call that reached the interrupt, leaving
        // only that call in the fatal's trace (trace_to_string adds {main})
        if self.oom_unwind {
            bt = ZArray::from_owned_list(bt.map_entry_prefix_owned(1, |_, value| value.clone()));
        }
        trace_to_string(self, &bt)
    }

    // ---- uncaught exceptions -----------------------------------------------------------------

    pub fn uncaught_exception(&mut self) {
        self.uncaught_exception_with(E::ERROR);
    }

    /// Run the installed `set_exception_handler` callback for `ex`, if any.
    /// Returns the exception still to report, or `None` when a handler
    /// consumed it (`user_exception_handler` + the recursion in
    /// `call_function`'s tail).
    fn exception_handler_round(&mut self, mut ex: ZObj, severity: i64) -> Option<ZObj> {
        if severity != E::ERROR {
            return Some(ex);
        }
        loop {
            // is_unwind_exit: an exit skips the handler entirely
            if ex.flags() & crate::object::oflags::EXIT_EXCEPTION != 0 {
                return None;
            }
            if self.exception_handler.is_undef() {
                return Some(ex);
            }
            let h = self.exception_handler.clone();
            // the running handler is pushed and unset for the call, so a
            // handler that installs its own keeps it (GH-13446)
            self.exception_handlers.push(h.clone());
            self.exception_handler = Zval::Undef;
            // the handler runs from a fresh top-level frame, which the trace
            // shows without a caller location
            self.exc_handler_call = true;
            let _ = self.call_value(&h, vec![Zval::Obj(ex.clone())]);
            self.exc_handler_call = false;
            match self.exception.take() {
                Some(next) if next.flags() & crate::object::oflags::UNWIND_EXIT != 0 => {
                    self.exiting = true;
                    return None;
                }
                None => {
                    // PHP's restore step: the saved handler comes back only
                    // when the call left no handler installed
                    if self.exception_handler.is_undef() {
                        self.exception_handler =
                            self.exception_handlers.pop().unwrap_or(Zval::Undef);
                    }
                    return None;
                }
                Some(next) if self.exception_handler.is_undef() => {
                    // the handler threw without installing a replacement; the
                    // recursion finds no handler and reports it right away
                    // (throw_exception_internal's !execute_data branch)
                    return Some(next);
                }
                // a replacement was installed: it takes the handler's exception
                Some(next) => ex = next,
            }
        }
    }

    /// `exception_error` / user exception handler.
    pub fn uncaught_exception_with(&mut self, severity: i64) {
        let Some(ex) = self.exception.take() else {
            return;
        };
        if ex.flags() & crate::object::oflags::UNWIND_EXIT != 0 {
            self.exiting = true;
            return;
        }
        if self.exiting && self.bailout {
            return;
        }
        // set_exception_handler: `user_exception_handler`,
        // with the recursion its callee performs. The running handler is
        // pushed and unset for the call, so one a handler installs itself
        // stays current (GH-13446). An exception the handler throws is handed
        // to that newly installed handler, or reported uncaught when none is
        // left (GH-10695); it is never chained onto the original.
        let Some(ex) = self.exception_handler_round(ex, severity) else {
            return;
        };
        let ce = ex.ce().clone();
        let is_parse = ce.name.eq_ignore_ascii_case(b"ParseError");
        let is_compile = ce.name.eq_ignore_ascii_case(b"CompileError");
        if is_parse || is_compile {
            let msg = self.zval_to_bytes_silent(&ex_prop(&ex, EX_MESSAGE));
            let file = ZStr::new(self.zval_to_bytes_silent(&ex_prop(&ex, EX_FILE)));
            let line = crate::vm::ops::to_long(&ex_prop(&ex, EX_LINE));
            let level = if is_parse { E::PARSE } else { E::COMPILE_ERROR };
            let s = if self.ini_on(b"html_errors") {
                let mut o = format!("<br />\n<b>{}</b>:  ", error_type_str(level)).into_bytes();
                o.extend_from_slice(&crate::builtins::html::escape_html_compat(self, &msg));
                o.extend_from_slice(b" in <b>");
                o.extend_from_slice(&file);
                o.extend_from_slice(format!("</b> on line <b>{line}</b><br />\n").as_bytes());
                o
            } else {
                let mut o = format!("\n{}: ", error_type_str(level)).into_bytes();
                o.extend_from_slice(&msg);
                o.extend_from_slice(b" in ");
                o.extend_from_slice(&file);
                o.extend_from_slice(format!(" on line {line}\n").as_bytes());
                o
            };
            let display = self
                .ini
                .get(b"display_errors".as_slice())
                .map(|v| v.as_bytes().to_vec())
                .unwrap_or_else(|| b"1".to_vec());
            let hidden = display.is_empty() || display == b"0";
            if !hidden {
                self.echo_bytes(&s);
            }
            // error_cb sets EG(exit_status) = 255 for E_PARSE/E_COMPILE_ERROR
            self.exit_status = 255;
            // php_error_cb: a hidden fatal still fails the request
            if hidden && !self.headers_sent && self.response_code <= 200 {
                self.status_line = Some(b"HTTP/1.0 500 Internal Server Error".to_vec());
            }
            return;
        }
        // __toString of the exception (user overridable). PHP unwraps a
        // by-reference return here (`unwrap_reference`), so `&__toString`
        // reaches the same string path. `exception_error` calls it as a
        // top-level function (`call_known_instance_method`), so the frame
        // has no caller: the trace shows "[internal function]" and anything it
        // creates inside the internal Exception::__toString has no active file.
        self.exc_handler_call = true;
        // get_executed_filename walks to the first user frame; while
        // `__toString` runs as a top-level call that frame is the internal
        // method itself, so PHP finds none and reports "[no active file]"
        let saved_main = self.main_finished;
        self.main_finished = true;
        let s = self
            .call_method_by_name(&Zval::Obj(ex.clone()), b"__tostring", Vec::new())
            .map(|v| v.unref());
        self.main_finished = saved_main;
        self.exc_handler_call = false;
        // A __toString that throws leaves its exception pending where PHP's
        // `exception_error` returned it to the request shutdown code,
        // which reports that one as the uncaught exception instead
        if self.exception.is_some() {
            self.uncaught_exception_with(severity);
            return;
        }
        let mut str_val = match &s {
            Some(Zval::Str(s)) => s.to_vec(),
            _ => self.zval_to_bytes_silent(&ex_prop(&ex, EX_STRING)),
        };
        if let Some(Zval::Str(s)) = &s {
            set_ex_prop(&ex, EX_STRING, Zval::Str(s.clone()));
            str_val = s.to_vec();
        }
        let file = self.zval_to_bytes_silent(&ex_prop(&ex, EX_FILE));
        let line = crate::vm::ops::to_long(&ex_prop(&ex, EX_LINE));
        let level_str = error_type_str(severity);
        let file = if file.is_empty() {
            b"Unknown".to_vec()
        } else {
            file
        };
        // `error_va(E_ERROR | E_DONT_BAIL, "Uncaught %S\n  thrown")`
        // records this text for `error_get_last()`, without the "in file" tail
        crate::metrics::record_exception_uncaught();
        let mut recorded = b"Uncaught ".to_vec();
        recorded.extend_from_slice(&str_val);
        recorded.extend_from_slice(b"\n  thrown");
        self.last_error = Some((
            severity,
            String::from_utf8_lossy(&recorded).into_owned(),
            ZStr::from_slice(&file),
            line as u32,
        ));
        self.last_fatal_trace = None;
        let out = if self.ini_on(b"html_errors") {
            // php_error_cb's E_ERROR branch: "  thrown" is the tail of the
            // message, so the whole message is escaped.
            let mut msg = b"Uncaught ".to_vec();
            msg.extend_from_slice(&str_val);
            msg.extend_from_slice(b"\n  thrown");
            let mut o = format!("<br />\n<b>{level_str}</b>:  ").into_bytes();
            o.extend_from_slice(&crate::builtins::html::escape_html_compat(self, &msg));
            o.extend_from_slice(b" in <b>");
            o.extend_from_slice(&file);
            o.extend_from_slice(format!("</b> on line <b>{line}</b><br />\n").as_bytes());
            o
        } else {
            let mut o = format!("\n{level_str}: Uncaught ").into_bytes();
            o.extend_from_slice(&str_val);
            o.extend_from_slice(b"\n  thrown in ");
            o.extend_from_slice(&file);
            o.extend_from_slice(format!(" on line {line}\n").as_bytes());
            o
        };
        if self.error_reporting & severity != 0 && self.ini_on(b"display_errors") {
            self.echo_bytes(&out);
        }
        if severity == E::ERROR {
            if !self.ini_on(b"display_errors") && !self.headers_sent && self.response_code <= 200 {
                self.status_line = Some(b"HTTP/1.0 500 Internal Server Error".to_vec());
            }
            self.exit_status = 255;
        }
    }
}

/// Display name for messages: "Class::method" or "func", matching PHP's %s on get_active_function_or_method_name.
pub fn func_display_name(f: &crate::func::Func) -> String {
    match f.scope {
        Some(id) => {
            let decl = crate::class::class_by_id(id);
            if decl.name.contains(&0) {
                decl.name.c_str()
            } else {
                format!("{}::{}", decl.name.c_str(), f.name.to_string_lossy())
            }
        }
        None => f.name.to_string_lossy(),
    }
}

/// Full display name for return type errors ("%s%s%s(): Return value...").
pub fn func_full_display_name(f: &crate::func::Func) -> String {
    match f.scope {
        Some(id) => format!(
            "{}::{}",
            crate::class::class_by_id(id).name.c_str(),
            f.name.to_string_lossy()
        ),
        None => f.name.to_string_lossy(),
    }
}

fn func_trace_name(f: &crate::func::Func) -> ZStr {
    f.name.clone()
}

/// `trace_to_string` (include_main).
pub fn trace_to_string(vm: &mut Vm, trace: &ZArray) -> String {
    let mut s: Vec<u8> = Vec::new();
    let mut num = 0;
    for entry in trace.entry_cursors() {
        let Some(k) = entry.key_read() else { continue };
        let Some(frame) = entry.query(|_, fr| fr.deref()) else {
            continue;
        };
        match frame {
            Zval::Arr(fr) => build_trace_string(vm, &mut s, &fr, num),
            // trace_to_string: a non-array frame is skipped with a warning
            _ => {
                let i = match &*k {
                    Key::Int(i) => *i,
                    _ => 0,
                };
                vm.warn(format!("Expected array for frame {i}"));
                continue;
            }
        }
        num += 1;
    }
    s.extend_from_slice(format!("#{num} {{main}}").as_bytes());
    String::from_utf8_lossy(&s).into_owned()
}

pub fn trace_to_bytes(vm: &mut Vm, trace: &ZArray) -> Vec<u8> {
    let mut s: Vec<u8> = Vec::new();
    let mut num = 0;
    for entry in trace.entry_cursors() {
        let Some(k) = entry.key_read() else { continue };
        let Some(frame) = entry.query(|_, fr| fr.deref()) else {
            continue;
        };
        match frame {
            Zval::Arr(fr) => build_trace_string(vm, &mut s, &fr, num),
            _ => {
                let i = match &*k {
                    Key::Int(i) => *i,
                    _ => 0,
                };
                vm.warn(format!("Expected array for frame {i}"));
                continue;
            }
        }
        num += 1;
    }
    s.extend_from_slice(format!("#{num} {{main}}").as_bytes());
    s
}

fn build_trace_string(vm: &mut Vm, s: &mut Vec<u8>, fr: &ArrayHandle, num: usize) {
    s.extend_from_slice(format!("#{num} ").as_bytes());
    match fr.get_str(b"file").as_deref() {
        Some(Zval::Str(f)) => {
            let line = match fr.get_str(b"line").as_deref() {
                Some(Zval::Long(l)) => *l,
                Some(_) => {
                    // _build_trace_string: a non-int line still renders as 0
                    vm.warn("Line is not an int");
                    0
                }
                None => 0,
            };
            s.extend_from_slice(f);
            s.extend_from_slice(format!("({line}): ").as_bytes());
        }
        Some(_) => {
            vm.warn("File name is not a string");
            s.extend_from_slice(b"[unknown file]: ");
        }
        None => s.extend_from_slice(b"[internal function]: "),
    }
    for k in [&b"class"[..], b"type", b"function"] {
        if let Some(v) = fr.get_str(k) {
            match v.deref() {
                // TRACE_APPEND_KEY: smart_str_appends (%s) stops at a NUL,
                // which is how "class@anonymous\0file:line$0" is displayed
                Zval::Str(st) => s.extend_from_slice(st.c_str().as_bytes()),
                _ => {
                    let msg = match k {
                        b"class" => "Value for class is not a string",
                        b"type" => "Value for type is not a string",
                        _ => "Value for function is not a string",
                    };
                    vm.warn(msg);
                    s.extend_from_slice(b"[unknown]");
                }
            }
        }
    }
    s.push(b'(');
    match fr.get_str(b"args").as_deref() {
        Some(Zval::Arr(args)) => {
            let start = s.len();
            for (k, v) in args.iter() {
                if let Key::Str(name) = &*k {
                    s.extend_from_slice(name);
                    s.extend_from_slice(b": ");
                }
                build_trace_arg(vm, s, &v.deref());
            }
            if s.len() != start {
                s.truncate(s.len() - 2);
            }
        }
        Some(_) => vm.warn("args element is not an array"),
        None => {}
    }
    s.extend_from_slice(b")\n");
}

fn build_trace_arg(vm: &Vm, s: &mut Vec<u8>, v: &Zval) {
    match v {
        Zval::Arr(_) => s.extend_from_slice(b"Array, "),
        Zval::Obj(o) => {
            if o.ce().is_enum() {
                s.extend_from_slice(crate::zval::prefix_nul(o.class_name().as_bytes()));
                s.extend_from_slice(b"::");
                s.extend_from_slice(&crate::builtins::enums::case_name(o));
                s.extend_from_slice(b", ");
            } else {
                s.extend_from_slice(b"Object(");
                #[cfg(not(target_os = "wasi"))]
                if let Some(name) = crate::builtins::ffi::debug_name(o) {
                    s.extend_from_slice(name.as_bytes());
                } else {
                    s.extend_from_slice(crate::zval::prefix_nul(o.class_name().as_bytes()));
                }
                s.extend_from_slice(b"), ");
            }
        }
        Zval::Resource(r) => {
            // trace args render resources like output buffering
            s.extend_from_slice(format!("Resource id #{}", r.id).as_bytes());
            s.extend_from_slice(b", ");
        }
        _ => {
            append_scalar(vm, s, v, vm.exception_param_max_len as usize);
            s.extend_from_slice(b", ");
        }
    }
}

/// `smart_str_append_scalar` with string truncation.
pub fn append_scalar(vm: &Vm, s: &mut Vec<u8>, v: &Zval, truncate: usize) {
    match v {
        Zval::Undef | Zval::Null => s.extend_from_slice(b"NULL"),
        Zval::Bool(b) => s.extend_from_slice(if *b { b"true" } else { b"false" }),
        Zval::Double(d) => {
            s.extend_from_slice(super::fmt::format_double_zero_frac(*d, vm.precision).as_bytes())
        }
        Zval::Long(l) => s.extend_from_slice(l.to_string().as_bytes()),
        Zval::Str(st) => {
            s.push(b'\'');
            append_escaped(s, &st[..st.len().min(truncate)]);
            if st.len() > truncate {
                s.extend_from_slice(b"...");
            }
            s.push(b'\'');
        }
        _ => {}
    }
}

/// `smart_str_append_escaped`.
pub fn append_escaped(s: &mut Vec<u8>, b: &[u8]) {
    for &c in b {
        if c < 32 || c == b'\\' || c > 126 {
            s.push(b'\\');
            match c {
                b'\n' => s.push(b'n'),
                b'\r' => s.push(b'r'),
                b'\t' => s.push(b't'),
                0x0c => s.push(b'f'),
                0x0b => s.push(b'v'),
                b'\\' => s.push(b'\\'),
                0x1b => s.push(b'e'),
                _ => {
                    s.push(b'x');
                    let hex = b"0123456789ABCDEF";
                    s.push(hex[(c >> 4) as usize]);
                    s.push(hex[(c & 0xf) as usize]);
                }
            }
        } else {
            s.push(c);
        }
    }
}

/// Is `ce` a subclass of the builtin class named `lc`?
pub fn is_instance_of_name(ce: &Rc<ClassEntry>, lc: &[u8]) -> bool {
    ce.is_subclass_of_name(lc)
}
