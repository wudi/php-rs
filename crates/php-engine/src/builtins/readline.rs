//! ext/readline: `readline()` and friends (`ext/readline/readline.c`) and the
//! `php -a` interactive shell (`ext/readline/readline_cli.c`).
//!
//! The reference build links libedit. This one uses `rustyline` when stdin is
//! a terminal and reads one byte at a time otherwise, so the pipe lane has no
//! prompts or echo, exactly like `el_wgetc`. The history file encoding
//! (`_HiStOrY_V2_`) and `readline_info()`'s libedit key set are implemented
//! directly, so the observable state matches.

use std::cell::{Cell, RefCell};

use super::{arg, has_arg};
use crate::array::{Key, ZArray};
use crate::func::BuiltinFn;
use crate::vm::ops::to_long;
use crate::vm::{E, Vm};
use crate::zval::{ZStr, Zval};

/// libedit's `rl_library_version` (the reference links libedit)
const LIBRARY_VERSION: &str = "EditLine wrapper";
/// `DEFAULT_PROMPT` (readline_cli.c:58)
const DEFAULT_PROMPT: &str = "\\b \\> ";
const HISTFILE_MAGIC: &[u8] = b"_HiStOrY_V2_\n";

type Editor = rustyline::Editor<Helper, rustyline::history::DefaultHistory>;

/// The readline module's globals (`rl_*` and the two callback zvals).
#[derive(Default)]
struct State {
    /// `rl_line_buffer`: the last line the editor returned, terminator included
    line_buffer: Vec<u8>,
    point: i64,
    end: i64,
    readline_name: Vec<u8>,
    attempted_completion_over: i64,
    /// `_readline_completion`
    completion: Option<Zval>,
    /// `_prepped_callback`
    callback: Option<Zval>,
    /// libedit dispatches the first completed line (one byte per call) to the
    /// callback as ""; from then on a call takes a whole line
    callback_primed: bool,
    /// libedit's history list
    history: Vec<Vec<u8>>,
    /// `rl_initialize` keeps one terminal editor per process
    editor: Option<Editor>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
    /// the VM a completion callback re-enters from inside the editor
    static CUR_VM: Cell<*mut Vm> = const { Cell::new(std::ptr::null_mut()) };
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| f(&mut s.borrow_mut()))
}

// ---- the terminal editor ------------------------------------------------

/// `rl_attempted_completion_function`: the callback registered by
/// `readline_completion_function()`.
#[derive(Default)]
struct Helper;

impl rustyline::completion::Completer for Helper {
    type Candidate = rustyline::completion::Pair;
    fn complete(
        &self,
        line: &str,
        pos: usize,
        _ctx: &rustyline::Context<'_>,
    ) -> rustyline::Result<(usize, Vec<Self::Candidate>)> {
        Ok(php_completion(line, pos).unwrap_or((pos, Vec::new())))
    }
}
impl rustyline::hint::Hinter for Helper {
    type Hint = String;
}
impl rustyline::highlight::Highlighter for Helper {}
impl rustyline::validate::Validator for Helper {}
impl rustyline::Helper for Helper {}

/// `php_readline_completion_cb`: call the PHP callback with (text, start, end)
/// and turn the array it returns into candidates.
fn php_completion(line: &str, pos: usize) -> Option<(usize, Vec<rustyline::completion::Pair>)> {
    let cb = with(|s| s.completion.clone())?;
    let vm = CUR_VM.with(|c| c.get());
    if vm.is_null() {
        return None;
    }
    let start = line[..pos]
        .rfind(|c: char| {
            !(c.is_alphanumeric() || c == '_' || c == '$' || c == '\\' || c == '#' || c == ':')
        })
        .map_or(0, |i| {
            i + line[i..].chars().next().map_or(1, |c| c.len_utf8())
        });
    let text = &line[start..pos];
    // SAFETY: `read_line_tty` publishes its caller's `&mut Vm` for exactly the
    // editor call and does not touch it until the pointer is withdrawn.
    let vm = unsafe { &mut *vm };
    let r = vm.call_value(
        &cb,
        vec![
            Zval::Str(ZStr::from(text)),
            Zval::Long(start as i64),
            Zval::Long(pos as i64),
        ],
    )?;
    let Zval::Arr(a) = r.deref() else {
        return None;
    };
    let mut out = Vec::new();
    for v in a.values() {
        let Some(s) = vm.to_zstr(&v.deref()) else {
            continue;
        };
        let s = s.to_string_lossy();
        if s.starts_with(text) {
            out.push(rustyline::completion::Pair {
                display: s.clone(),
                replacement: s,
            });
        }
    }
    (!out.is_empty()).then_some((start, out))
}

/// `rl_initialize`: one editor per process, seeded with libedit's history.
fn make_editor() -> Editor {
    use rustyline::config::Configurer;

    // libedit writes no escape sequences for these modes, and no bell when a
    // completion has no match
    let mut builder = rustyline::Config::builder()
        .bracketed_paste(false)
        .bell_style(rustyline::config::BellStyle::None);
    Configurer::enable_synchronized_output(&mut builder, false);
    let config = builder
        .max_history_size(usize::MAX / 2)
        .unwrap_or_default()
        .history_ignore_space(false)
        // libedit keeps duplicates
        .history_ignore_dups(false)
        .unwrap_or_default()
        .auto_add_history(false)
        .build();
    let mut ed = Editor::with_default(config).expect("the terminal editor starts");
    for entry in with(|s| s.history.clone()) {
        let _ = ed.add_history_entry(String::from_utf8_lossy(&entry).into_owned());
    }
    ed
}

fn read_line_tty(vm: *mut Vm, prompt: &[u8]) -> Option<Vec<u8>> {
    let mut ed = match with(|s| s.editor.take()) {
        Some(ed) => ed,
        None => make_editor(),
    };
    let p = String::from_utf8_lossy(prompt).into_owned();
    CUR_VM.with(|c| c.set(vm));
    let r = ed.readline(&p);
    CUR_VM.with(|c| c.set(std::ptr::null_mut()));
    with(|s| s.editor = Some(ed));
    let line = r.ok()?.into_bytes();
    let mut raw = line.clone();
    raw.push(b'\n');
    with(|s| {
        s.line_buffer = raw;
        s.point = 0;
        s.end = 0;
    });
    Some(line)
}

fn read_byte() -> Option<u8> {
    let mut b = 0u8;
    loop {
        let n = unsafe { libc::read(0, &mut b as *mut u8 as *mut libc::c_void, 1) };
        match n {
            1 => return Some(b),
            0 => return None,
            _ => {
                if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                    return None;
                }
            }
        }
    }
}

/// `readline(prompt)`: the line without its terminator, or NULL at end of
/// input. Off a terminal libedit prints no prompt and echoes nothing.
fn read_line(vm: *mut Vm, prompt: &[u8]) -> Option<Vec<u8>> {
    if unsafe { libc::isatty(0) } == 1 {
        return read_line_tty(vm, prompt);
    }
    let mut raw = Vec::new();
    let mut term = None;
    loop {
        match read_byte() {
            // libedit ends a line at "\r" as well, and keeps it in the buffer
            Some(b @ (b'\n' | b'\r')) => {
                term = Some(b);
                break;
            }
            Some(b) => raw.push(b),
            None => {
                // a last line with no terminator is still handed to the
                // caller; only the next call reports NULL
                if raw.is_empty() {
                    return None;
                }
                break;
            }
        }
    }
    // both the return value and rl_line_buffer are C strings: everything from
    // a NUL on, terminator included, is invisible to PHP
    let nul = raw.iter().position(|&b| b == 0);
    if let Some(k) = nul {
        raw.truncate(k);
    }
    // rl_line_buffer keeps the terminator readline() strips
    let mut buf = raw.clone();
    if nul.is_none() {
        if let Some(t) = term {
            buf.push(t);
        }
    }
    with(|s| {
        s.line_buffer = buf;
        s.point = 0;
        s.end = 0;
    });
    // a line whose first byte is a NUL reads back as a NULL line (but the
    // line is consumed, and line_buffer does get truncated to "")
    if nul == Some(0) {
        return None;
    }
    // readline() strips a trailing "\n" but not a "\r"
    if nul.is_none() && term == Some(b'\r') {
        raw.push(b'\r');
    }
    Some(raw)
}

// ---- history file (`_HiStOrY_V2_`) --------------------------------------

/// libedit's history encoding: space/backslash/tab/newline as octal, C0 as
/// `\^X`, 0x7f as `\^?`, 0x80..0x9f as `\M^X`, everything else verbatim.
/// A NUL ends the entry (libedit stores C strings).
fn encode_entry(e: &[u8], out: &mut Vec<u8>) {
    for &b in e {
        match b {
            0 => break,
            b' ' | b'\\' | b'\t' | b'\n' => out.extend_from_slice(format!("\\{b:03o}").as_bytes()),
            1..=31 => {
                out.push(b'\\');
                out.push(b'^');
                out.push(b + 0x40);
            }
            0x7f => out.extend_from_slice(b"\\^?"),
            0x80..=0x9f => {
                out.extend_from_slice(b"\\M^");
                out.push((b & 0x1f) | 0x40);
            }
            _ => out.push(b),
        }
    }
}

fn decode_entry(line: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < line.len() {
        let b = line[i];
        i += 1;
        if b != b'\\' {
            if b == 0 {
                break;
            }
            out.push(b);
            continue;
        }
        let Some(&c) = line.get(i) else { break };
        i += 1;
        match c {
            b'0'..=b'7' => {
                let mut v = (c - b'0') as u32;
                let mut n = 1;
                while n < 3 {
                    match line.get(i) {
                        Some(&d @ b'0'..=b'7') => {
                            v = v * 8 + (d - b'0') as u32;
                            i += 1;
                            n += 1;
                        }
                        _ => break,
                    }
                }
                if v == 0 {
                    break;
                }
                out.push(v as u8);
            }
            b'x' => {
                let mut v = 0u32;
                let mut n = 0;
                while n < 2 {
                    match line.get(i).and_then(|d| (*d as char).to_digit(16)) {
                        Some(d) => {
                            v = v * 16 + d;
                            i += 1;
                            n += 1;
                        }
                        None => break,
                    }
                }
                if v == 0 {
                    break;
                }
                out.push(v as u8);
            }
            b'n' => out.push(b'\n'),
            b't' => out.push(b'\t'),
            b'r' => out.push(b'\r'),
            b'b' => out.push(8),
            b'f' => out.push(12),
            b'v' => out.push(11),
            b'a' => out.push(7),
            b'e' => out.push(0x1b),
            b'^' => {
                let Some(&d) = line.get(i) else { break };
                i += 1;
                out.push(if d == b'?' { 0x7f } else { d & 0x1f });
            }
            b'M' => match line.get(i) {
                Some(b'-') => {
                    let Some(&d) = line.get(i + 1) else { break };
                    i += 2;
                    out.push(d | 0x80);
                }
                Some(b'^') => {
                    let Some(&d) = line.get(i + 1) else { break };
                    i += 2;
                    out.push((d & 0x1f) | 0x80);
                }
                // `\M` alone: the backslash is dropped, as for any other char
                _ => out.push(b'M'),
            },
            other => out.push(other),
        }
    }
    out
}

/// `read_history(path)`: appends to the current list. libedit refuses a file
/// without the V2 header.
fn load_history(path: &[u8]) -> bool {
    let name = String::from_utf8_lossy(path).into_owned();
    let Ok(data) = std::fs::read(&name) else {
        return false;
    };
    let Some(rest) = data.strip_prefix(HISTFILE_MAGIC) else {
        return false;
    };
    let mut parts: Vec<&[u8]> = rest.split(|&b| b == b'\n').collect();
    if parts.last() == Some(&&b""[..]) {
        parts.pop();
    }
    with(|s| {
        for p in parts {
            s.history.push(decode_entry(p));
        }
    });
    true
}

/// `write_history(path)`: truncates the file and writes the whole list.
fn save_history(path: &[u8]) -> bool {
    let mut out = HISTFILE_MAGIC.to_vec();
    with(|s| {
        for e in &s.history {
            encode_entry(e, &mut out);
            out.push(b'\n');
        }
    });
    let name = String::from_utf8_lossy(path).into_owned();
    std::fs::write(&name, &out).is_ok()
}

fn add_history(entry: &[u8]) {
    let mut ed = with(|s| {
        s.history.push(entry.to_vec());
        s.editor.take()
    });
    if let Some(ed) = &mut ed {
        let _ = ed.add_history_entry(String::from_utf8_lossy(entry).into_owned());
    }
    with(|s| s.editor = ed);
}

fn clear_history() {
    let mut ed = with(|s| {
        s.history.clear();
        s.editor.take()
    });
    if let Some(ed) = &mut ed {
        let _ = ed.clear_history();
    }
    with(|s| s.editor = ed);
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
    load_history(&history_file);

    // EG(exit_status) = 0; earlier snippets keep whatever they set
    vm.exit_status = 0;
    let mut code: Vec<u8> = Vec::new();
    let mut history_lines_to_write = 0usize;
    while let Some(line) = read_line(vm as *mut Vm, &prompt) {
        if line == b"exit" || line == b"quit" {
            break;
        }
        // a blank first line is not a snippet
        if code.is_empty() && line.is_empty() {
            continue;
        }
        if line.first() == Some(&b'#') && line.get(1) != Some(&b'[') {
            if let Some(eq) = line[1..].iter().position(|&b| b == b'=') {
                let name = &line[1..1 + eq];
                let value = &line[1 + eq + 1..];
                let mut args = [
                    Zval::Str(ZStr::from_slice(name)),
                    Zval::Str(ZStr::from_slice(value)),
                ];
                crate::builtins::errfuncs::ini_set_impl(vm, &mut args, false);
                add_history(&line);
                prompt = get_prompt(vm, "php", '>');
                continue;
            }
        }
        code.extend_from_slice(&line);
        code.push(b'\n');
        if !line.is_empty() {
            add_history(&line);
            history_lines_to_write += 1;
        }
        let (valid, next) = is_valid_code(vm, &code);
        prompt = next;
        if !valid {
            continue;
        }
        if history_lines_to_write > 0 {
            save_history(&history_file);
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

fn readline(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let prompt = match a.first().map(|v| v.deref()) {
        Some(Zval::Str(s)) => s.to_vec(),
        _ => Vec::new(),
    };
    match read_line(vm as *mut Vm, &prompt) {
        Some(line) => Zval::Str(ZStr::new(line)),
        None => Zval::Bool(false),
    }
}

fn readline_info(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    if !has_arg(a, 0) || matches!(arg(a, 0), Zval::Null) {
        let (line_buffer, point, end, name, over) = with(|s| {
            (
                s.line_buffer.clone(),
                s.point,
                s.end,
                s.readline_name.clone(),
                s.attempted_completion_over,
            )
        });
        let mut out = ZArray::new();
        out.set(Key::from("line_buffer"), Zval::Str(ZStr::new(line_buffer)));
        out.set(Key::from("point"), Zval::Long(point));
        out.set(Key::from("end"), Zval::Long(end));
        out.set(
            Key::from("library_version"),
            Zval::Str(ZStr::from(LIBRARY_VERSION)),
        );
        out.set(Key::from("readline_name"), Zval::Str(ZStr::new(name)));
        out.set(Key::from("attempted_completion_over"), Zval::Long(over));
        return Zval::arr(out);
    }
    let what = vm.zval_to_bytes_silent(&arg(a, 0));
    // the frame's count predates the default fill, so it is ZEND_NUM_ARGS():
    // `$value` defaults to null and a filler null must not read as a setter
    let passed = vm.frames.last().map(|f| f.num_args as usize).unwrap_or(0) > 1;
    let eq = |s: &[u8]| what.eq_ignore_ascii_case(s);
    if eq(b"line_buffer") {
        let old = with(|s| s.line_buffer.clone());
        if passed {
            let Some(v) = vm.to_zstr(&arg(a, 1)) else {
                return Zval::Null;
            };
            with(|s| {
                s.end = v.as_bytes().len() as i64;
                s.line_buffer = v.to_vec();
            });
        }
        return Zval::Str(ZStr::new(old));
    }
    if eq(b"point") {
        return Zval::Long(with(|s| s.point));
    }
    if eq(b"end") {
        return Zval::Long(with(|s| s.end));
    }
    if eq(b"library_version") {
        return Zval::Str(ZStr::from(LIBRARY_VERSION));
    }
    if eq(b"readline_name") {
        let old = with(|s| s.readline_name.clone());
        if passed {
            let Some(v) = vm.to_zstr(&arg(a, 1)) else {
                return Zval::Null;
            };
            with(|s| s.readline_name = v.to_vec());
        }
        return Zval::Str(ZStr::new(old));
    }
    if eq(b"attempted_completion_over") {
        let old = with(|s| s.attempted_completion_over);
        if passed {
            let v = to_long(&arg(a, 1));
            with(|s| s.attempted_completion_over = v);
        }
        return Zval::Long(old);
    }
    Zval::Null
}

fn readline_add_history(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let line = vm.zval_to_bytes_silent(&arg(a, 0));
    add_history(&line);
    Zval::Bool(true)
}

fn readline_clear_history(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    clear_history();
    Zval::Bool(true)
}

fn readline_read_history(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let path = match arg(a, 0) {
        Zval::Str(s) => s.to_vec(),
        // a NULL filename: libedit fails instead of reading a default file
        _ => return Zval::Bool(false),
    };
    if crate::builtins::fs::check_open_basedir(vm, &path) {
        return Zval::Bool(false);
    }
    Zval::Bool(load_history(&path))
}

fn readline_write_history(vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let path = match arg(a, 0) {
        Zval::Str(s) => s.to_vec(),
        // a NULL filename writes nothing and reports success
        _ => return Zval::Bool(true),
    };
    if crate::builtins::fs::check_open_basedir(vm, &path) {
        return Zval::Bool(false);
    }
    Zval::Bool(save_history(&path))
}

fn readline_completion_function(_vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let cb = arg(a, 0);
    with(|s| s.completion = Some(cb));
    Zval::Bool(true)
}

fn readline_callback_handler_install(_vm: &mut Vm, a: &mut [Zval]) -> Zval {
    let cb = arg(a, 1);
    with(|s| {
        s.callback = Some(cb);
        s.callback_primed = false;
    });
    Zval::Bool(true)
}

fn readline_callback_read_char(vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let Some(cb) = with(|s| s.callback.clone()) else {
        return Zval::Null;
    };
    if !with(|s| s.callback_primed) {
        // the first line is consumed a byte per call and reaches the callback
        // as "" (measured on the libedit build)
        return match read_byte() {
            None => callback_dispatch(vm, &cb, None),
            Some(b'\n' | b'\r') => {
                with(|s| s.callback_primed = true);
                callback_dispatch(vm, &cb, Some(Vec::new()))
            }
            Some(_) => Zval::Null,
        };
    }
    let mut line = Vec::new();
    loop {
        match read_byte() {
            // a partial line at end of input is dropped; the next call
            // reports end of input
            None if line.is_empty() => return callback_dispatch(vm, &cb, None),
            None => return Zval::Null,
            Some(b'\n' | b'\r') => return callback_dispatch(vm, &cb, Some(line)),
            Some(b) => line.push(b),
        }
    }
}

fn callback_dispatch(vm: &mut Vm, cb: &Zval, line: Option<Vec<u8>>) -> Zval {
    let arg = match line {
        Some(l) => Zval::Str(ZStr::new(l)),
        None => Zval::Null,
    };
    vm.call_value(cb, vec![arg]);
    Zval::Null
}

fn readline_callback_handler_remove(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    let had = with(|s| {
        s.callback_primed = false;
        s.callback.take().is_some()
    });
    Zval::Bool(had)
}

/// libedit's `rl_redisplay` only repaints the terminal; there is no terminal
/// editor running between calls, so both are no-ops off it.
fn readline_redisplay(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::Null
}

fn readline_on_new_line(_vm: &mut Vm, _a: &mut [Zval]) -> Zval {
    Zval::Null
}

pub static FUNCS: &[(&str, BuiltinFn)] = &[
    ("readline", readline as BuiltinFn),
    ("readline_info", readline_info),
    ("readline_add_history", readline_add_history),
    ("readline_clear_history", readline_clear_history),
    ("readline_read_history", readline_read_history),
    ("readline_write_history", readline_write_history),
    ("readline_completion_function", readline_completion_function),
    (
        "readline_callback_handler_install",
        readline_callback_handler_install,
    ),
    ("readline_callback_read_char", readline_callback_read_char),
    (
        "readline_callback_handler_remove",
        readline_callback_handler_remove,
    ),
    ("readline_redisplay", readline_redisplay),
    ("readline_on_new_line", readline_on_new_line),
];
