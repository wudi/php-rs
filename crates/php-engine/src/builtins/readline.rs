//! PHP readline and the interactive shell. The editor and history belong to
//! the request so a PHP callback can reenter the VM without a global VM pointer.

mod completion;
mod editor;
mod history;

use super::{arg, fs, has_arg};
use crate::args::Arguments as CallArgs;
use crate::array::{Key, ZArray};
use crate::func::BuiltinFn;
use crate::vm::ops::to_long;
use crate::vm::{E, Vm};
use crate::zval::{ZStr, Zval};
use editor::{Editor, Event};
use std::path::{Path, PathBuf};

const DEFAULT_PROMPT: &str = "\\b \\> ";

// Match the backend selected by the reference build on each platform.
const GNU: bool = cfg!(target_os = "linux");

#[derive(Default)]
struct GnuState {
    done: i32,
    pending: u8,
    prompt: Vec<u8>,
    terminal_name: Vec<u8>,
    append: Option<u8>,
    suppress_append: bool,
    erase_empty_line: i32,
}

impl GnuState {
    fn append_character(&self) -> u8 {
        self.append.unwrap_or(b' ')
    }
}

#[derive(Default)]
pub(crate) struct State {
    initialized: bool,
    shell: bool,
    terminal: std::rc::Weak<editor::Terminal>,
    history: history::History,
    completion: Option<Zval>,
    callback: Option<(Zval, Option<Editor>)>,
    line: Vec<u8>,
    point: i32,
    end: i32,
    name: Option<Vec<u8>>,
    gnu: GnuState,
    over: i32,
}

fn before_nul(bytes: &[u8]) -> &[u8] {
    bytes.split(|&b| b == 0).next().unwrap_or_default()
}

impl State {
    fn initialize(&mut self) {
        if !self.initialized {
            self.initialized = true;
            if !GNU {
                self.line.clear();
                self.end = 0;
                editor::check_terminal();
            }
        }
    }

    fn add(&mut self, line: &[u8]) {
        self.initialize();
        self.history.add(line);
    }

    fn info(&self, key: &str) -> Zval {
        match key {
            "line_buffer" => Zval::Str(ZStr::from_slice(&self.line)),
            "point" => Zval::Long(self.point.into()),
            "end" => Zval::Long(self.end.into()),
            "mark" => Zval::Long(0),
            "done" => Zval::Long(self.gnu.done.into()),
            "pending_input" => Zval::Long(self.gnu.pending.into()),
            "prompt" => Zval::Str(ZStr::from_slice(&self.gnu.prompt)),
            "terminal_name" => Zval::Str(ZStr::from_slice(&self.gnu.terminal_name)),
            "completion_append_character" => {
                let byte = self.gnu.append_character();
                Zval::Str(ZStr::from_slice(before_nul(&[byte])))
            }
            "completion_suppress_append" => Zval::Bool(self.gnu.suppress_append),
            "erase_empty_line" => Zval::Long(self.gnu.erase_empty_line.into()),
            "library_version" => Zval::from(if GNU { "8.2" } else { "EditLine wrapper" }),
            "readline_name" => {
                Zval::Str(ZStr::from_slice(self.name.as_deref().unwrap_or(if GNU {
                    b"other"
                } else {
                    b""
                })))
            }
            "attempted_completion_over" => Zval::Long(self.over.into()),
            _ => Zval::Null,
        }
    }
}

fn read_line(vm: &mut Vm, prompt: Option<&[u8]>) -> Option<Vec<u8>> {
    vm.ext.readline.initialize();
    let mut editor = Editor::new(&mut vm.ext.readline, prompt.unwrap_or_default());
    match editor.read(vm, false) {
        Event::Line(line) => Some(line),
        Event::Eof | Event::Pending => None,
    }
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
                // `try` swallows an exit or a fatal in the prompt code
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
    let histfile = Path::new(fs::os_path(&history_file));
    vm.ext.readline.shell = true;
    vm.ext.readline.initialize();
    let _ = vm.ext.readline.history.read(histfile);

    // EG(exit_status) = 0; earlier snippets keep whatever they set
    vm.exit_status = 0;
    let mut code: Vec<u8> = Vec::new();
    let mut history_lines_to_write = 0usize;
    while let Some(line) = read_line(vm, Some(&prompt)) {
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
            vm.ext.readline.add(&line);
            prompt = get_prompt(vm, "php", '>');
            continue;
        }
        code.extend_from_slice(&line);
        code.push(b'\n');
        if !line.is_empty() {
            vm.ext.readline.add(&line);
            history_lines_to_write += 1;
        }
        let (valid, next) = is_valid_code(vm, &code);
        prompt = next;
        if !valid {
            continue;
        }
        if history_lines_to_write > 0 {
            let _ = vm.ext.readline.history.write(histfile);
            history_lines_to_write = 0;
        }
        vm.repl_eval(&code);
        code.clear();
        // `try` catches exit/die and a fatal bailout: the shell goes on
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
    let prompt = match a.first().map(|v| v.deref()) {
        Some(Zval::Str(s)) => Some(s.to_vec()),
        _ => None,
    };
    match read_line(vm, prompt.as_deref()) {
        Some(line) => Zval::Str(ZStr::new(line)),
        None => Zval::Bool(false),
    }
}

fn readline_info(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    const KEYS: &[&str] = &[
        "line_buffer",
        "point",
        "end",
        #[cfg(target_os = "linux")]
        "mark",
        #[cfg(target_os = "linux")]
        "done",
        #[cfg(target_os = "linux")]
        "pending_input",
        #[cfg(target_os = "linux")]
        "prompt",
        #[cfg(target_os = "linux")]
        "terminal_name",
        #[cfg(target_os = "linux")]
        "completion_append_character",
        #[cfg(target_os = "linux")]
        "completion_suppress_append",
        #[cfg(target_os = "linux")]
        "erase_empty_line",
        "library_version",
        "readline_name",
        "attempted_completion_over",
    ];
    if !has_arg(a, 0) || matches!(arg(a, 0), Zval::Null) {
        let mut out = ZArray::new();
        for &key in KEYS {
            out.set(Key::from(key), vm.ext.readline.info(key));
        }
        return Zval::arr(out);
    }
    let what = vm.zval_to_bytes_silent(&arg(a, 0));
    let Some(&key) = KEYS
        .iter()
        .find(|k| what.eq_ignore_ascii_case(k.as_bytes()))
    else {
        return Zval::Null;
    };
    let old = vm.ext.readline.info(key);
    // Only an explicitly passed second argument is a setter, including null.
    if vm.frames.last().is_some_and(|f| f.num_args > 1) {
        match key {
            "line_buffer" | "readline_name" => {
                let Some(v) = vm.to_zstr(&arg(a, 1)) else {
                    return Zval::Null;
                };
                let bytes = before_nul(v.as_bytes()).to_vec();
                if key == "line_buffer" {
                    vm.ext.readline.line = bytes;
                    vm.ext.readline.end = v.as_bytes().len() as i32;
                } else {
                    vm.ext.readline.name = Some(bytes);
                }
            }
            "done" => vm.ext.readline.gnu.done = to_long(&arg(a, 1)) as i32,
            "erase_empty_line" => vm.ext.readline.gnu.erase_empty_line = to_long(&arg(a, 1)) as i32,
            "completion_suppress_append" => {
                vm.ext.readline.gnu.suppress_append = vm.is_true(&arg(a, 1))
            }
            "pending_input" | "completion_append_character" => {
                let Some(value) = vm.to_zstr(&arg(a, 1)) else {
                    return Zval::Null;
                };
                let byte = value.as_bytes().first().copied().unwrap_or_default();
                if key == "pending_input" {
                    vm.ext.readline.gnu.pending = byte;
                } else {
                    vm.ext.readline.gnu.append = Some(byte);
                }
            }
            "attempted_completion_over" => vm.ext.readline.over = to_long(&arg(a, 1)) as i32,
            _ => {}
        }
    }
    old
}

fn readline_add_history(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let line = vm.zval_to_bytes_silent(&arg(a, 0));
    vm.ext.readline.add(&line);
    Zval::Bool(true)
}

fn readline_clear_history(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    vm.ext.readline.initialize();
    vm.ext.readline.history.0.clear();
    Zval::Bool(true)
}

#[cfg(target_os = "linux")]
fn readline_list_history(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    let mut out = ZArray::new();
    for line in &vm.ext.readline.history.0 {
        out.push(Zval::Str(ZStr::from_slice(line)));
    }
    Zval::arr(out)
}

fn history_path(vm: &mut Vm, a: &mut CallArgs) -> Option<PathBuf> {
    if let Some(Zval::Str(s)) = a.first().map(|v| v.deref()) {
        let p = s.as_bytes();
        if p.is_empty() || fs::check_open_basedir(vm, p) {
            return None;
        }
        return Some(PathBuf::from(fs::os_path(&fs::abs_path(vm, p))));
    }
    // The extension's default is the login account's .history. Only the
    // interactive shell uses PHP_HISTFILE and HOME/.php_history.
    history::account_home().map(|home| home.join(".history"))
}

fn readline_read_history(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(path) = history_path(vm, a) else {
        return Zval::Bool(false);
    };
    vm.ext.readline.initialize();
    Zval::Bool(vm.ext.readline.history.read(&path).unwrap_or(false))
}

fn readline_write_history(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let Some(path) = history_path(vm, a) else {
        return Zval::Bool(false);
    };
    vm.ext.readline.initialize();
    Zval::Bool(vm.ext.readline.history.write(&path).is_ok())
}

fn readline_completion_function(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    vm.ext.readline.completion = Some(arg(a, 0));
    Zval::Bool(true)
}

fn readline_callback_handler_install(vm: &mut Vm, a: &mut CallArgs) -> Zval {
    let prompt = vm.zval_to_bytes_silent(&arg(a, 0));
    let state = &mut vm.ext.readline;
    state.initialize();
    state.callback = None;
    let editor = Editor::new(state, &prompt);
    state.callback = Some((arg(a, 1), Some(editor)));
    Zval::Bool(true)
}

fn readline_callback_read_char(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    // Move only the editor out during completion. A PHP completion handler
    // can remove or replace this callback while it is running.
    let Some(mut editor) = vm
        .ext
        .readline
        .callback
        .as_mut()
        .and_then(|(_, e)| e.take())
    else {
        return Zval::Null;
    };
    let event = editor.read(vm, true);
    if let Some((cb, slot @ None)) = &mut vm.ext.readline.callback {
        *slot = Some(editor);
        let cb = cb.clone();
        let value = match event {
            Event::Line(line) => Zval::Str(ZStr::new(line)),
            Event::Eof => Zval::Null,
            Event::Pending => return Zval::Null,
        };
        vm.call_value(&cb, vec![value]);
        if GNU
            && let Some((_, Some(editor))) = &mut vm.ext.readline.callback
            && editor.needs_prompt()
        {
            editor.redisplay();
        }
    }
    Zval::Null
}

fn readline_callback_handler_remove(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    Zval::Bool(vm.ext.readline.callback.take().is_some())
}

fn readline_redisplay(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    vm.ext.readline.initialize();
    if let Some((_, Some(editor))) = &mut vm.ext.readline.callback {
        editor.redisplay();
    }
    Zval::Null
}

fn readline_on_new_line(vm: &mut Vm, _a: &mut CallArgs) -> Zval {
    if let Some((_, Some(editor))) = &mut vm.ext.readline.callback {
        editor.new_line();
    }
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
    #[cfg(target_os = "linux")]
    php_function!("readline", readline_list_history() -> array),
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
