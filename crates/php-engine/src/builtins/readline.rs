//! ext/readline: `readline()` and friends (`ext/readline/readline.c`) and the
//! `php -a` interactive shell (`ext/readline/readline_cli.c`).
//!
//! The reference build links libedit, so this one links the same library and
//! lets it own everything a terminal decides: prompt rendering, editing, the
//! non-tty read path, the terminfo warning, end of input, and the history file
//! codec (`<editline/readline.h>`; signatures below are copied from it).

use crate::args::Arguments as CallArgs;
use std::cell::{Cell, RefCell};
use std::ffi::{CStr, CString, c_char, c_int};

use super::{arg, has_arg};
use crate::array::{Key, ZArray};
use crate::func::BuiltinFn;
use crate::vm::ops::to_long;
use crate::vm::{E, Vm};
use crate::zval::{ZStr, Zval};

/// `DEFAULT_PROMPT` (readline_cli.c:58)
const DEFAULT_PROMPT: &str = "\\b \\> ";

// libedit's readline compatibility layer.
#[link(name = "edit")]
unsafe extern "C" {
    fn readline(prompt: *const c_char) -> *mut c_char;
    fn add_history(line: *const c_char) -> c_int;
    fn using_history();
    fn clear_history();
    fn read_history(file: *const c_char) -> c_int;
    fn write_history(file: *const c_char) -> c_int;
    fn rl_redisplay();
    fn rl_on_new_line() -> c_int;
    fn rl_callback_handler_install(prompt: *const c_char, handler: extern "C" fn(*mut c_char));
    fn rl_callback_read_char();
    fn rl_callback_handler_remove();
    fn rl_completion_matches(
        text: *const c_char,
        generator: extern "C" fn(*const c_char, c_int) -> *mut c_char,
    ) -> *mut *mut c_char;
    static mut rl_line_buffer: *mut c_char;
    static mut rl_point: c_int;
    static mut rl_end: c_int;
    static mut rl_library_version: *const c_char;
    static mut rl_readline_name: *mut c_char;
    static mut rl_attempted_completion_over: c_int;
    static mut rl_attempted_completion_function:
        Option<extern "C" fn(*const c_char, c_int, c_int) -> *mut *mut c_char>;
}

/// The module's PHP-side state: the two callback zvals and the C copies the
/// `readline_info()` setters hand to libedit.
#[derive(Default)]
struct State {
    /// `_readline_completion`
    completion: Option<Zval>,
    /// `_prepped_callback`
    callback: Option<Zval>,
    /// `_readline_array`: entries the completion generator walks, one per call
    matches: Vec<CString>,
    match_index: usize,
    /// `php_readline_custom_line_buffer` / `..._readline_name`
    line_buffer_copy: Option<CString>,
    name_copy: Option<CString>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
    /// the VM a completion/callback re-enters from inside libedit
    pub(super) static CUR_VM: Cell<*mut std::ffi::c_void> = const { Cell::new(std::ptr::null_mut()) };
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

/// A byte string as libedit would see it: a C string, so the first NUL ends it.
fn cstr(b: &[u8]) -> CString {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    CString::new(&b[..end]).expect("no interior NUL")
}

/// Read one of libedit's `char *` globals as bytes (`SAFE_STRING`: NULL is "").
fn cbytes(p: *const c_char) -> Vec<u8> {
    if p.is_null() {
        return Vec::new();
    }
    // SAFETY: libedit keeps these NUL-terminated for the life of the process
    unsafe { CStr::from_ptr(p) }.to_bytes().to_vec()
}

// ---- reading lines -------------------------------------------------------

/// `readline(prompt)`: the line without its terminator, or NULL at end of
/// input. libedit owns the prompt, the echo, the non-tty path and EOF.
fn read_line(vm: *mut std::ffi::c_void, prompt: Option<&[u8]>) -> Option<Vec<u8>> {
    let p = prompt.map(cstr);
    // SAFETY: libedit only reads the prompt for the duration of the call
    let ptr = p.as_ref().map_or(std::ptr::null(), |p| p.as_ptr());
    // the completion callback may re-enter the VM from inside libedit
    let _callback = super::native_callback_context::Restore::replace(&CUR_VM, vm);
    // SAFETY: libedit returns a malloc'd C string or NULL
    let raw = unsafe { readline(ptr) };
    if raw.is_null() {
        return None;
    }
    // SAFETY: `raw` is a C string libedit allocated and nothing else frees
    let line = unsafe { CStr::from_ptr(raw) }.to_bytes().to_vec();
    // SAFETY: `readline()`'s result is libedit's malloc, freed the same way
    unsafe { libc::free(raw as *mut libc::c_void) };
    Some(line)
}

/// `php_readline_completion_cb`: ask PHP for candidates, then let libedit
/// expand them (it computes the common prefix and frees the strings).
extern "C" fn completion_cb(text: *const c_char, start: c_int, end: c_int) -> *mut *mut c_char {
    let Some(cb) = with(|s| s.completion.clone()) else {
        return std::ptr::null_mut();
    };
    let vm = CUR_VM.with(|c| c.get());
    if vm.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: `text` is libedit's C string for the duration of this call
    let text = unsafe { CStr::from_ptr(text) };
    // SAFETY: the read publishes its caller's `&mut Vm` for exactly this call
    let vm = unsafe { &mut *vm.cast::<Vm<'_>>() };
    let r = vm.call_value(
        &cb,
        vec![
            Zval::Str(ZStr::from_slice(text.to_bytes())),
            Zval::Long(start as i64),
            Zval::Long(end as i64),
        ],
    );
    let Some(r) = r else {
        return std::ptr::null_mut();
    };
    let mut matches = Vec::new();
    if let Zval::Arr(a) = r.deref() {
        for v in a.values() {
            if let Some(s) = vm.to_zstr(&v.deref()) {
                matches.push(cstr(s.as_bytes()));
            }
        }
    }
    if matches.is_empty() {
        // libedit reads matches[2], so the empty list is three pointers
        // (readline.c: `matches = calloc(3, sizeof(char *))`)
        let empty = cstr(b"");
        let arr =
            unsafe { libc::calloc(3, std::mem::size_of::<*mut c_char>()) } as *mut *mut c_char;
        if arr.is_null() {
            return std::ptr::null_mut();
        }
        // SAFETY: `arr` is three nulled slots; libedit frees entries and array
        unsafe {
            *arr = libc::strdup(empty.as_ptr());
        }
        return arr;
    }
    with(|s| {
        s.matches = matches;
        s.match_index = 0;
    });
    // SAFETY: `rl_completion_matches` walks the generator below
    unsafe { rl_completion_matches(text.as_ptr(), match_gen) }
}

/// `_readline_command_generator`: the next entry that starts with `text`.
extern "C" fn match_gen(text: *const c_char, state: c_int) -> *mut c_char {
    // SAFETY: `text` is libedit's C string for the duration of this call
    let text = unsafe { CStr::from_ptr(text) }.to_bytes();
    with(|s| {
        if state == 0 {
            s.match_index = 0;
        }
        loop {
            let Some(entry) = s.matches.get(s.match_index) else {
                return std::ptr::null_mut();
            };
            let hit = entry.as_bytes().starts_with(text);
            let ptr = entry.as_ptr();
            s.match_index += 1;
            if hit {
                // SAFETY: libedit frees every match with free()
                return unsafe { libc::strdup(ptr) };
            }
        }
    })
}

/// `add_history`: libedit copies the line into its own list.
fn history_add(line: &[u8]) {
    let c = cstr(line);
    // SAFETY: libedit only reads the argument
    unsafe { add_history(c.as_ptr()) };
}

// ---- prompts and the input state machine --------------------------------

/// `cli_get_prompt`: expand `cli.prompt` (`\\ \n \t \e \v \b \> \``), evaluating
/// backtick code as "php prompt code" with its output folded into the prompt.
fn get_prompt(vm: &mut Vm, block: &str, last: char) -> Vec<u8> {
    let spec = match vm.ini.get(b"cli.prompt".as_slice()) {
        Some(v) => v.as_bytes().to_vec(),
        None => DEFAULT_PROMPT.as_bytes().to_vec(),
    };
    let mut out = Vec::new();
    let mut warned = false;
    let mut i = 0;
    while i < spec.len() {
        let b = spec[i];
        if b == b'\\' {
            match spec.get(i + 1).copied().unwrap_or(0) {
                b'\\' => {
                    out.push(b'\\');
                    i += 1;
                }
                b'n' => {
                    out.push(b'\n');
                    i += 1;
                }
                b't' => {
                    out.push(b'\t');
                    i += 1;
                }
                b'e' => {
                    out.push(0x1b);
                    i += 1;
                }
                b'v' => {
                    out.extend_from_slice(crate::builtins::constants::PHP_VERSION.as_bytes());
                    i += 1;
                }
                b'b' => {
                    out.extend_from_slice(block.as_bytes());
                    i += 1;
                }
                b'>' => {
                    out.push(last as u8);
                    i += 1;
                }
                b'`' => {
                    out.push(b'`');
                    i += 1;
                }
                // an unknown escape keeps the backslash and reprocesses the char
                _ => out.push(b'\\'),
            }
        } else if b == b'`' {
            if let Some(rel) = spec[i + 1..].iter().position(|&c| c == b'`') {
                let end = i + 1 + rel;
                let code = spec[i + 1..end].to_vec();
                vm.sapi_capture = Some(Vec::new());
                vm.repl_eval_named(&code, b"php prompt code");
                if let Some(cap) = vm.sapi_capture.take() {
                    out.extend_from_slice(&cap);
                }
                // `zend_try` swallows an exit or a fatal in the prompt code
                vm.exiting = false;
                vm.bailout = false;
                i = end;
            }
        } else if b & 0x80 == 0 {
            out.push(b);
        } else {
            if !warned {
                vm.error_at(
                    E::WARNING,
                    "prompt contains unsupported unicode characters",
                    ZStr::from("Unknown"),
                    0,
                );
                warned = true;
            }
            out.push(b'?');
        }
        i += 1;
    }
    out
}

#[derive(Clone, Copy, PartialEq)]
enum CodeType {
    Body,
    SString,
    SStringEsc,
    DString,
    DStringEsc,
    CommentLine,
    CommentBlock,
    HeredocStart,
    Heredoc,
    Outside,
}

/// `cli_is_valid_code`: a lexical state machine (not the parser) deciding
/// whether the accumulated input is a complete snippet, plus its prompt.
fn is_valid_code(vm: &mut Vm, code: &[u8]) -> (bool, Vec<u8>) {
    let len = code.len();
    let at = |i: usize| code.get(i).copied().unwrap_or(0);
    let mut valid_end = true;
    let mut last_valid_end = true;
    // parentheses (`brace_count`) and braces (`brackets_count`), as in the C
    let mut parens = 0i32;
    let mut braces = 0i32;
    let mut ty = CodeType::Body;
    let mut tag_start = 0usize;
    let mut tag_len = 0usize;
    let mut i = 0;
    while i < len {
        match ty {
            CodeType::Body => match code[i] {
                b'{' => {
                    braces += 1;
                    valid_end = false;
                }
                b'}' => {
                    if braces > 0 {
                        braces -= 1;
                    }
                    valid_end = braces == 0;
                }
                b'(' => {
                    parens += 1;
                    valid_end = false;
                }
                b')' => {
                    if parens > 0 {
                        parens -= 1;
                    }
                    valid_end = false;
                }
                b';' => valid_end = parens == 0 && braces == 0,
                b' ' | b'\r' | b'\n' | b'\t' => {}
                b'\'' => ty = CodeType::SString,
                b'"' => ty = CodeType::DString,
                b'#' => {
                    if at(i + 1) == b'[' {
                        valid_end = false;
                    } else {
                        ty = CodeType::CommentLine;
                    }
                }
                b'/' => {
                    if at(i + 1) == b'/' {
                        i += 1;
                        ty = CodeType::CommentLine;
                    } else if at(i + 1) == b'*' {
                        last_valid_end = valid_end;
                        valid_end = false;
                        ty = CodeType::CommentBlock;
                        i += 1;
                    } else {
                        valid_end = false;
                    }
                }
                b'?' => {
                    if at(i + 1) == b'>' {
                        i += 1;
                        ty = CodeType::Outside;
                    } else {
                        valid_end = false;
                    }
                }
                b'<' => {
                    valid_end = false;
                    if i + 2 < len && at(i + 1) == b'<' && at(i + 2) == b'<' {
                        i += 2;
                        ty = CodeType::HeredocStart;
                        tag_len = 0;
                    }
                }
                _ => valid_end = false,
            },
            CodeType::SString => {
                if code[i] == b'\\' {
                    ty = CodeType::SStringEsc;
                } else if code[i] == b'\'' {
                    ty = CodeType::Body;
                }
            }
            CodeType::SStringEsc => ty = CodeType::SString,
            CodeType::DString => {
                if code[i] == b'\\' {
                    ty = CodeType::DStringEsc;
                } else if code[i] == b'"' {
                    ty = CodeType::Body;
                }
            }
            CodeType::DStringEsc => ty = CodeType::DString,
            CodeType::CommentLine => {
                if code[i] == b'\n' {
                    ty = CodeType::Body;
                }
            }
            CodeType::CommentBlock => {
                if i > 0 && code[i - 1] == b'*' && code[i] == b'/' {
                    ty = CodeType::Body;
                    valid_end = last_valid_end;
                }
            }
            CodeType::HeredocStart => match code[i] {
                b' ' | b'\t' | b'\'' | b'"' => {}
                b'\r' | b'\n' => {
                    // a heredoc without a label is malformed
                    ty = if tag_len > 0 {
                        CodeType::Heredoc
                    } else {
                        CodeType::Body
                    };
                }
                _ => {
                    if tag_len == 0 {
                        tag_start = i;
                    }
                    tag_len += 1;
                }
            },
            CodeType::Heredoc => {
                if i + 1 >= tag_len
                    && code[i + 1 - tag_len..=i] == code[tag_start..tag_start + tag_len]
                {
                    let next = at(i + 1);
                    // the label must end here: no identifier byte may follow
                    if (next.is_ascii_alphanumeric() || next == b'_' || next >= 0x80) || i < tag_len
                    {
                        i += 1;
                        continue;
                    }
                    // flexible heredoc: only indentation may precede the label
                    let mut p = i - tag_len;
                    while p > 0 && (code[p] == b' ' || code[p] == b'\t') {
                        p -= 1;
                    }
                    if code[p] == b'\n' {
                        ty = CodeType::Body;
                    }
                }
            }
            CodeType::Outside => {
                let short_tags = vm.ini.get(b"short_open_tag".as_slice()).is_none_or(|v| {
                    !matches!(v.as_bytes(), b"" | b"0")
                        && !v.as_bytes().eq_ignore_ascii_case(b"off")
                });
                if (short_tags && i > 0 && code[i - 1] == b'<' && code[i] == b'?')
                    || (i > 3 && &code[i - 4..=i] == b"<?php")
                {
                    ty = CodeType::Body;
                }
            }
        }
        i += 1;
    }

    let prompt = match ty {
        CodeType::SString | CodeType::SStringEsc => get_prompt(vm, "php", '\''),
        CodeType::DString | CodeType::DStringEsc => get_prompt(vm, "php", '"'),
        CodeType::CommentBlock => get_prompt(vm, "/* ", '>'),
        CodeType::Heredoc => get_prompt(vm, "<<<", '>'),
        CodeType::Outside => get_prompt(vm, "   ", '>'),
        _ => {
            if parens != 0 {
                get_prompt(vm, "php", '(')
            } else if braces != 0 {
                get_prompt(vm, "php", '{')
            } else {
                get_prompt(vm, "php", '>')
            }
        }
    };
    ((valid_end && braces == 0), prompt)
}

// ---- the shell (`cli_shell_run`) ----------------------------------------

/// `cli_shell_run`: the `-a` loop. The request is already started by
/// `Vm::repl_start`; this returns `EG(exit_status)`.
pub fn cli_shell_run(vm: &mut Vm) -> i32 {
    let mut prompt = get_prompt(vm, "php", '>');
    // auto_prepend_file is not run: php-rs has no auto_prepend support
    let history_file: Vec<u8> = match std::env::var_os("PHP_HISTFILE") {
        Some(p) => p.as_encoded_bytes().to_vec(),
        None => {
            let home = std::env::var_os("HOME").unwrap_or_default();
            let mut p = home.as_encoded_bytes().to_vec();
            p.extend_from_slice(b"/.php_history");
            p
        }
    };
    let histfile = cstr(&history_file);
    // SAFETY: libedit reads the file; a missing one is not an error
    unsafe { read_history(histfile.as_ptr()) };

    // EG(exit_status) = 0; earlier snippets keep whatever they set
    vm.exit_status = 0;
    let mut code: Vec<u8> = Vec::new();
    let mut history_lines_to_write = 0usize;
    while let Some(line) = read_line(std::ptr::from_mut(vm).cast(), Some(&prompt)) {
        if line == b"exit" || line == b"quit" {
            break;
        }
        // a blank first line is not a snippet
        if code.is_empty() && line.is_empty() {
            continue;
        }
        if line.first() == Some(&b'#')
            && line.get(1) != Some(&b'[')
            && let Some(eq) = line[1..].iter().position(|&b| b == b'=')
        {
            let name = &line[1..1 + eq];
            let value = &line[1 + eq + 1..];
            let mut args = CallArgs::from([
                Zval::Str(ZStr::from_slice(name)),
                Zval::Str(ZStr::from_slice(value)),
            ]);
            crate::builtins::errfuncs::ini_set_impl(vm, &mut args, false);
            history_add(&line);
            prompt = get_prompt(vm, "php", '>');
            continue;
        }
        code.extend_from_slice(&line);
        code.push(b'\n');
        if !line.is_empty() {
            history_add(&line);
            history_lines_to_write += 1;
        }
        let (valid, next) = is_valid_code(vm, &code);
        prompt = next;
        if !valid {
            continue;
        }
        if history_lines_to_write > 0 {
            // libedit truncates and rewrites the whole list: readline_cli.c's
            // HAVE_LIBEDIT branch
            // SAFETY: libedit writes the file named above
            unsafe { write_history(histfile.as_ptr()) };
            history_lines_to_write = 0;
        }
        vm.repl_eval(&code);
        code.clear();
        // `zend_try` catches exit/die and a fatal bailout: the shell goes on
        vm.exiting = false;
        vm.bailout = false;
        if vm.sapi_pager.is_none() && vm.sapi_last_char != 0 && vm.sapi_last_char != b'\n' {
            vm.output_write(b"\n");
        }
        if vm.exception.is_some() {
            vm.uncaught_exception_with(E::WARNING);
        }
        vm.sapi_pager_flush();
        vm.sapi_last_char = 0;
    }
    vm.exit_status
}

// ---- the extension's functions ------------------------------------------

fn php_readline(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    // `|s!`: an absent or null prompt reaches libedit as NULL
    let prompt = match a.first().map(|v| v.deref()) {
        Some(Zval::Str(s)) => Some(s.to_vec()),
        _ => None,
    };
    match read_line(std::ptr::from_mut(vm).cast(), prompt.as_deref()) {
        Some(line) => Zval::Str(ZStr::new(line)),
        None => Zval::Bool(false),
    }
}

fn readline_info(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    if !has_arg(a, 0) || matches!(arg(a, 0), Zval::Null) {
        // SAFETY: plain reads of libedit's globals
        let (line_buffer, point, end, version, name, over) = unsafe {
            (
                cbytes(rl_line_buffer),
                rl_point,
                rl_end,
                cbytes(rl_library_version),
                cbytes(rl_readline_name),
                rl_attempted_completion_over,
            )
        };
        let mut out = ZArray::new();
        out.set(Key::from("line_buffer"), Zval::Str(ZStr::new(line_buffer)));
        out.set(Key::from("point"), Zval::Long(point as i64));
        out.set(Key::from("end"), Zval::Long(end as i64));
        out.set(Key::from("library_version"), Zval::Str(ZStr::new(version)));
        out.set(Key::from("readline_name"), Zval::Str(ZStr::new(name)));
        out.set(
            Key::from("attempted_completion_over"),
            Zval::Long(over as i64),
        );
        return Zval::arr(out);
    }
    let what = vm.zval_to_bytes_silent(&arg(a, 0));
    // the frame's count predates the default fill, so it is ZEND_NUM_ARGS():
    // `$value` defaults to null and a filler null must not read as a setter
    let passed = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0) > 1;
    let eq = |s: &[u8]| what.eq_ignore_ascii_case(s);
    if eq(b"line_buffer") {
        // SAFETY: plain read of libedit's global
        let old = cbytes(unsafe { rl_line_buffer });
        if passed {
            let Some(v) = vm.to_zstr(&arg(a, 1)) else {
                return Zval::Null;
            };
            let len = v.as_bytes().len() as c_int;
            let copy = cstr(v.as_bytes());
            // SAFETY: libedit only reads the buffer; the copy lives in STATE.
            // `rl_end` is the PHP string's length, NULs included (readline.c)
            unsafe {
                rl_line_buffer = copy.as_ptr() as *mut c_char;
                rl_end = len;
            }
            with(|s| s.line_buffer_copy = Some(copy));
        }
        return Zval::Str(ZStr::new(old));
    }
    if eq(b"point") {
        // SAFETY: plain read of libedit's global
        return Zval::Long(unsafe { rl_point } as i64);
    }
    if eq(b"end") {
        // SAFETY: plain read of libedit's global
        return Zval::Long(unsafe { rl_end } as i64);
    }
    if eq(b"library_version") {
        // SAFETY: plain read of libedit's global
        return Zval::Str(ZStr::new(cbytes(unsafe { rl_library_version })));
    }
    if eq(b"readline_name") {
        // SAFETY: plain read of libedit's global
        let old = cbytes(unsafe { rl_readline_name });
        if passed {
            let Some(v) = vm.to_zstr(&arg(a, 1)) else {
                return Zval::Null;
            };
            let copy = cstr(v.as_bytes());
            // SAFETY: libedit only reads the name; the copy lives in STATE
            unsafe { rl_readline_name = copy.as_ptr() as *mut c_char };
            with(|s| s.name_copy = Some(copy));
        }
        return Zval::Str(ZStr::new(old));
    }
    if eq(b"attempted_completion_over") {
        // SAFETY: plain read of libedit's global
        let old = unsafe { rl_attempted_completion_over };
        if passed {
            let v = to_long(&arg(a, 1)) as c_int;
            // SAFETY: plain write of libedit's global
            unsafe { rl_attempted_completion_over = v };
        }
        return Zval::Long(old as i64);
    }
    Zval::Null
}

fn readline_add_history(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let line = vm.zval_to_bytes_silent(&arg(a, 0));
    history_add(&line);
    Zval::Bool(true)
}

fn readline_clear_history(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    // libedit needs the history list allocated first (readline.c)
    // SAFETY: libedit's own history API
    unsafe {
        using_history();
        clear_history();
    }
    Zval::Bool(true)
}

/// The path argument of `readline_read_history`/`readline_write_history`:
/// NULL when absent or null (`|p!`), which libedit maps to its default file.
fn path_arg(a: &mut CallArgs) -> Option<Vec<u8>> {
    match a.first().map(|v| v.deref()) {
        Some(Zval::Str(s)) => Some(s.to_vec()),
        _ => None,
    }
}

fn readline_read_history(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let path = path_arg(a);
    if let Some(p) = &path
        && crate::builtins::fs::check_open_basedir(vm, p)
    {
        return Zval::Bool(false);
    }
    let c = path.as_ref().map(|p| cstr(p));
    let ptr = c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
    // SAFETY: libedit reads the named file (NULL: its default)
    Zval::Bool(unsafe { read_history(ptr) } == 0)
}

fn readline_write_history(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let path = path_arg(a);
    if let Some(p) = &path
        && crate::builtins::fs::check_open_basedir(vm, p)
    {
        return Zval::Bool(false);
    }
    let c = path.as_ref().map(|p| cstr(p));
    let ptr = c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
    // SAFETY: libedit writes the named file (NULL: its default)
    Zval::Bool(unsafe { write_history(ptr) } == 0)
}

fn readline_completion_function(_vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let cb = arg(a, 0);
    with(|s| s.completion = Some(cb));
    // SAFETY: libedit calls this pointer from inside readline()
    unsafe { rl_attempted_completion_function = Some(completion_cb) };
    Zval::Bool(true)
}

fn readline_callback_handler_install(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let prompt = cstr(&vm.zval_to_bytes_silent(&arg(a, 0)));
    let cb = arg(a, 1);
    if with(|s| s.callback.is_some()) {
        // SAFETY: libedit installed the previous handler
        unsafe { rl_callback_handler_remove() };
    }
    with(|s| s.callback = Some(cb));
    // SAFETY: libedit owns the handler from here on
    unsafe { rl_callback_handler_install(prompt.as_ptr(), callback_handler) };
    Zval::Bool(true)
}

/// `php_rl_callback_handler`: hand one completed line (NULL at end of input)
/// to the PHP callback.
extern "C" fn callback_handler(line: *mut c_char) {
    let Some(cb) = with(|s| s.callback.clone()) else {
        return;
    };
    let vm = CUR_VM.with(|c| c.get());
    if vm.is_null() {
        return;
    }
    let arg = if line.is_null() {
        Zval::Null
    } else {
        Zval::Str(ZStr::new(cbytes(line)))
    };
    // SAFETY: the read publishes its caller's `&mut Vm` for exactly this call
    unsafe { &mut *vm.cast::<Vm<'_>>() }.call_value(&cb, vec![arg]);
}

fn readline_callback_read_char(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    if with(|s| s.callback.is_some()) {
        // the handler above re-enters the VM from inside libedit
        let _callback = super::native_callback_context::Restore::replace(
            &CUR_VM,
            std::ptr::from_mut(vm).cast(),
        );
        // SAFETY: libedit dispatches one ready line to `callback_handler`
        unsafe { rl_callback_read_char() };
    }
    Zval::Null
}

fn readline_callback_handler_remove(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    if with(|s| s.callback.take().is_some()) {
        // SAFETY: only called for a handler libedit installed
        unsafe { rl_callback_handler_remove() };
        return Zval::Bool(true);
    }
    Zval::Bool(false)
}

fn readline_redisplay(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    // libedit's rl_redisplay does not initialize the history list itself
    // (bug #72538), which readline.c works around with using_history()
    // SAFETY: libedit's own terminal repaint
    unsafe {
        using_history();
        rl_redisplay();
    }
    Zval::Null
}

fn readline_on_new_line(_vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    // SAFETY: libedit's own cursor bookkeeping
    unsafe { rl_on_new_line() };
    Zval::Null
}

pub static FUNCS: &[crate::builtins::signatures::Function] = &[
    crate::builtins::signatures::Function {
        name: "readline",
        module: "readline",
        handler: php_readline as BuiltinFn,
        signature: Some(|| crate::builtins::signatures::Signature {
            params: vec![crate::func::ParamInfo {
                name: crate::zval::ZStr::from_slice(b"prompt"),
                ty: Some(crate::types::TypeDecl::simple(33)),
                by_ref: false,
                variadic: false,
                default: Some(crate::constexpr::CExpr::Lit(crate::zval::Zval::Null)),
                default_text: Some("null".to_owned()),
                attrs: vec![],
                promoted: 0,
                prefer_ref: false,
            }],
            return_type: Some(crate::types::TypeDecl::simple(34)),
            flags: 4096,
            required: Some(0),
            attrs: vec![],
            doc: None,
            line_start: 1,
            line_end: 1,
        }),
    },
    php_function!("readline", readline_info(
        php_param!(var_name: (null|string) = php_default!(null)),
        php_param!(value: none = php_default!(null))
    ) -> mixed),
    php_function!("readline", readline_add_history(php_param!(prompt: string)) -> true),
    php_function!("readline", readline_clear_history() -> true),
    php_function!("readline", readline_read_history(php_param!(filename: (null|string) = php_default!(null))) -> bool),
    php_function!("readline", readline_write_history(php_param!(filename: (null|string) = php_default!(null))) -> bool),
    php_function!("readline", readline_completion_function(php_param!(callback: callable)) -> bool),
    php_function!("readline", readline_callback_handler_install(
        php_param!(prompt: string),
        php_param!(callback: callable)
    ) -> true),
    php_function!("readline", readline_callback_read_char() -> void),
    php_function!("readline", readline_callback_handler_remove() -> bool),
    php_function!("readline", readline_redisplay() -> void),
    php_function!("readline", readline_on_new_line() -> void),
];
