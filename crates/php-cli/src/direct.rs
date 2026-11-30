//! `sapi/cli/php_cli.c`'s mode table and the modes php-rs implements.
//!
//! clap ([`crate::cli`]) parses the options; this module replays them in argv
//! order because the reference's rules depend on that order (`-l` before `-r`
//! is ignored, after it is a conflict), and then runs `-r`, `-a`, `-l` and the
//! stdin filters (`-B`/`-R`/`-E`).

use std::process::ExitCode;

use php_engine::zval::ZStr;

const CONFLICT: &str = "Either execute direct code, process stdin or use a file.";
const RF_ONCE: &str = "You can use -R or -F only once.";
const F_ONCE: &str = "You can use -f only once.";
const R_ONCE: &str = "You can use -r only once.";
const B_ONCE: &str = "You can use -B only once.";
const E_ONCE: &str = "You can use -E only once.";
const HIGHLIGHT_FILES: &str = "Source highlighting only works for files.";
const STRIP_FILES: &str = "Source stripping only works for files.";

#[derive(Clone, Copy, Default, PartialEq)]
pub enum Mode {
    #[default]
    Standard,
    Direct,
    Stdin,
    Lint,
    Highlight,
    Strip,
    /// `--rf` / `--rc` / `--re` / `--rz` / `--ri`
    Reflect,
    /// `--ini` and `--ini=diff`
    Ini,
}

/// What the option scan decided: the mode, and the inputs that mode runs.
#[derive(Default)]
pub struct Scan {
    pub mode: Mode,
    pub interactive: bool,
    pub direct: Option<String>,
    pub script_file: Option<String>,
    pub exec_run: Option<String>,
    pub exec_begin: Option<String>,
    pub exec_end: Option<String>,
    /// `-d name=value` in command-line order.
    pub ini: Vec<(String, String)>,
    pub hide: bool,
    /// Argument of a reflection or `--ini` mode (`--ini=diff` stores `diff`).
    pub query: Option<String>,
    /// The reference's mode-conflict message, reported on stdout with exit 1.
    pub param_error: Option<&'static str>,
}

impl Scan {
    fn opt(&mut self, c: char, arg: Option<String>) {
        match c {
            'a' => {
                if !cfg!(feature = "ext-readline") {
                    self.param_error =
                        Some("Interactive shell (-a) requires the readline extension.");
                    return;
                }
                if !self.interactive {
                    if self.mode != Mode::Standard {
                        self.param_error = Some(CONFLICT);
                        return;
                    }
                    self.interactive = true;
                }
            }
            'd' => {
                if let Some(kv) = arg {
                    let (k, v) = kv.split_once('=').unwrap_or((kv.as_str(), "1"));
                    self.ini.push((k.to_string(), v.to_string()));
                }
            }
            'F' => {
                if self.mode == Mode::Stdin {
                    if self.exec_run.is_some() || self.script_file.is_some() {
                        self.param_error = Some(RF_ONCE);
                        return;
                    }
                } else if self.mode != Mode::Standard {
                    self.param_error = Some(CONFLICT);
                    return;
                }
                self.mode = Mode::Stdin;
                self.script_file = arg;
            }
            'f' => {
                if matches!(self.mode, Mode::Direct | Mode::Stdin) {
                    self.param_error = Some(CONFLICT);
                    return;
                }
                if self.script_file.is_some() {
                    self.param_error = Some(F_ONCE);
                    return;
                }
                self.script_file = arg;
            }
            'l' => {
                if self.mode == Mode::Standard {
                    self.mode = Mode::Lint;
                }
            }
            'r' => {
                if self.mode == Mode::Direct {
                    if self.direct.is_some() || self.script_file.is_some() {
                        self.param_error = Some(R_ONCE);
                        return;
                    }
                } else if self.mode != Mode::Standard || self.interactive {
                    self.param_error = Some(CONFLICT);
                    return;
                }
                self.mode = Mode::Direct;
                self.direct = arg;
            }
            'R' => {
                if self.mode == Mode::Stdin {
                    if self.exec_run.is_some() || self.script_file.is_some() {
                        self.param_error = Some(RF_ONCE);
                        return;
                    }
                } else if self.mode != Mode::Standard {
                    self.param_error = Some(CONFLICT);
                    return;
                }
                self.mode = Mode::Stdin;
                self.exec_run = arg;
            }
            'B' => {
                if self.mode == Mode::Stdin {
                    if self.exec_begin.is_some() {
                        self.param_error = Some(B_ONCE);
                        return;
                    }
                } else if self.mode != Mode::Standard || self.interactive {
                    self.param_error = Some(CONFLICT);
                    return;
                }
                self.mode = Mode::Stdin;
                self.exec_begin = arg;
            }
            'E' => {
                if self.mode == Mode::Stdin {
                    if self.exec_end.is_some() {
                        self.param_error = Some(E_ONCE);
                        return;
                    }
                } else if self.mode != Mode::Standard || self.interactive {
                    self.param_error = Some(CONFLICT);
                    return;
                }
                self.mode = Mode::Stdin;
                self.exec_end = arg;
            }
            's' => {
                if matches!(self.mode, Mode::Direct | Mode::Stdin) {
                    self.param_error = Some(HIGHLIGHT_FILES);
                    return;
                }
                self.mode = Mode::Highlight;
            }
            'w' => {
                if matches!(self.mode, Mode::Direct | Mode::Stdin) {
                    self.param_error = Some(STRIP_FILES);
                    return;
                }
                self.mode = Mode::Strip;
            }
            'H' => self.hide = true,
            // `--ri` (php_cli.c case 14). It replaces the mode and does not conflict.
            'M' => {
                self.mode = Mode::Reflect;
                self.query = Some(format!("ri:{}", arg.unwrap_or_default()));
            }
            '\u{10}' => {
                self.mode = Mode::Reflect;
                self.query = Some(format!("rf:{}", arg.unwrap_or_default()));
            }
            '\u{11}' => {
                self.mode = Mode::Reflect;
                self.query = Some(format!("rc:{}", arg.unwrap_or_default()));
            }
            '\u{12}' => {
                self.mode = Mode::Reflect;
                self.query = Some(format!("re:{}", arg.unwrap_or_default()));
            }
            '\u{13}' => {
                self.mode = Mode::Reflect;
                self.query = Some(format!("rz:{}", arg.unwrap_or_default()));
            }
            // `--ini` takes an optional argument only when attached (`--ini=diff`).
            '\u{15}' => {
                let value = arg.unwrap_or_default();
                if value.is_empty() || value == "diff" {
                    self.mode = Mode::Ini;
                    self.query = Some(value);
                } else {
                    self.param_error = Some("Unknown argument for --ini");
                }
            }
            // 'C'/'q'/'e' are accepted and ignored, as in the reference
            _ => {}
        }
    }
}

/// Replay the options clap recorded, in the order they appeared. php_cli.c
/// keeps scanning after a conflict, so a later one replaces the message.
pub fn scan(seq: &[(char, Option<String>)]) -> Scan {
    let mut s = Scan::default();
    for (c, arg) in seq {
        s.opt(*c, arg.clone());
    }
    s
}

/// `-r <code>`: `zend_eval_string_ex(exec_direct, NULL, "Command line code", 1)`
/// (php_cli.c:990). `args` are the script arguments that followed.
pub fn run_direct(s: &Scan, args: &[String]) -> ExitCode {
    // `-H` zeroes every argv entry before execution, the saved code included
    let code = match (&s.direct, s.hide) {
        (_, true) => String::new(),
        (Some(c), false) => c.clone(),
        (None, false) => String::new(),
    };
    // `-f <file> -r <code>`: the file is opened (and must exist) only to set
    // php_self/script_filename; its contents are never executed
    let (self_name, script_filename) = match &s.script_file {
        Some(f) => {
            if std::fs::File::open(f).is_err() {
                eprintln!("Could not open input file: {f}");
                return ExitCode::from(1);
            }
            (f.clone(), f.clone())
        }
        None => ("Standard input code".to_string(), String::new()),
    };
    let mut vm = crate::build_vm(&s.ini);
    vm.argv = std::iter::once(self_name)
        .chain(args.iter().cloned())
        .map(|a| ZStr::from(a.as_str()))
        .collect();
    vm.script_filename = Some(ZStr::from(script_filename));
    ExitCode::from(vm.run_direct(&code) as u8)
}

/// `php -a` (php_cli.c:869-962): the optional script whose presence only fills
/// the superglobals, then the interactive shell. The caller prints the banner.
#[cfg(feature = "ext-readline")]
pub fn run_shell(s: &Scan, args: &[String]) -> ExitCode {
    // `script_file = argv[php_optind]` unless -f set it
    let (script, rest) = match &s.script_file {
        Some(f) => (Some(f.clone()), args),
        None => match args.split_first() {
            Some((first, rest)) => (Some(first.clone()), rest),
            None => (None, args),
        },
    };
    if let Some(f) = &script {
        if std::fs::File::open(f).is_err() {
            eprintln!("Could not open input file: {f}");
            return ExitCode::from(1);
        }
    }
    let self_name = script
        .clone()
        .unwrap_or_else(|| "Standard input code".to_string());
    let mut vm = crate::build_vm(&s.ini);
    vm.argv = std::iter::once(self_name)
        .chain(rest.iter().cloned())
        .map(|a| ZStr::from(a.as_str()))
        .collect();
    vm.script_filename = Some(ZStr::from(script.unwrap_or_default()));
    if !vm.repl_start() {
        vm.shutdown();
        return ExitCode::from(vm.exit_status as u8);
    }
    php_engine::builtins::readline::cli_shell_run(&mut vm);
    vm.shutdown();
    // request shutdown's output still runs through the shell's write hook
    vm.sapi_pager_flush();
    ExitCode::from(vm.exit_status as u8)
}

/// `-l <file>`: `php_lint_script` (php_cli.c:952), including its two lines on
/// a failure. `path` is `None` when the script comes from stdin.
///
/// Lint runs the whole compile stage, not just the parser: Zend's compile-time
/// checks (a jump out of a finally block, for one) reject the file here too.
/// `ini` is the command line's `-d` set, so `display_errors=0` and
/// `fatal_error_backtraces=0` change the output the way they do under `php -l`.
pub fn lint(path: Option<&str>, ini: &[(String, String)]) -> ExitCode {
    // php_cli.c creates a separate request for every lint operand.
    let _request = php_engine::RequestGuard::begin();
    let (src, name) = match path {
        Some(p) => match std::fs::read(p) {
            Ok(src) => (src, p.to_string()),
            Err(_) => {
                // cli_seek_file_begin: the reference prints no errno detail
                eprintln!("Could not open input file: {p}");
                return ExitCode::from(1);
            }
        },
        None => {
            use std::io::Read;
            let mut src = Vec::new();
            let _ = std::io::stdin().read_to_end(&mut src);
            (src, "Standard input code".to_string())
        }
    };
    let mut vm = crate::build_vm(ini);
    if !vm.start_request() {
        vm.shutdown();
        return ExitCode::from(vm.exit_status as u8);
    }
    let status = vm.lint_source(&src, name.as_bytes());
    if status == 0 {
        vm.output_write(format!("No syntax errors detected in {name}\n").as_bytes());
    } else {
        vm.output_write(format!("Errors parsing {name}\n").as_bytes());
    }
    vm.shutdown();
    ExitCode::from(if status == 0 {
        vm.exit_status as u8
    } else {
        255
    })
}

/// The stdin-filter modes (`-B`/`-R`/`-F`/`-E`, php_cli.c:995): request
/// startup, then one input line at a time in the global scope, with `$argn`
/// (the line, newline stripped) and `$argi` (its 1-based number) set.
/// `-E` runs even after the loop stopped on a fatal error or a non-zero exit.
pub fn run_stdin(s: &Scan, args: &[String]) -> ExitCode {
    // php_cli.c:900: `-F <file>` names the program too (`php_self`)
    let self_name = s
        .script_file
        .clone()
        .unwrap_or_else(|| "Standard input code".to_string());
    let mut vm = crate::build_vm(&s.ini);
    vm.argv = std::iter::once(self_name.clone())
        .chain(args.iter().cloned())
        .map(|a| ZStr::from(a.as_str()))
        .collect();
    vm.script_filename = Some(ZStr::from(self_name));
    if !vm.repl_start() {
        vm.shutdown();
        return ExitCode::from(vm.exit_status as u8);
    }
    if let Some(code) = &s.exec_begin {
        vm.repl_eval_named(code.as_bytes(), b"Command line begin code");
        finish_iteration(&mut vm);
    }
    let mut n = 0i64;
    loop {
        if vm.exit_status != 0 {
            break;
        }
        // Drop the stdin lock before the script runs. `-F` code may
        // `fread(STDIN)`, and `Stdin` is one process-wide buffer: holding the
        // lock across `repl_eval` deadlocks that read (010.phpt).
        let mut text = Vec::new();
        let read = {
            let mut stdin = std::io::stdin().lock();
            use std::io::BufRead as _;
            stdin.read_until(b'\n', &mut text)
        };
        let Ok(nread) = read else { break };
        if nread == 0 {
            break;
        }
        n += 1;
        // the reference strips trailing \n and \r
        if text.last() == Some(&b'\n') {
            text.pop();
        }
        while text.last().is_some_and(|&b| b == b'\r') {
            text.pop();
        }
        drop(vm.var_replace(0, b"argn", ZStr::new(text).into()));
        drop(vm.var_replace(0, b"argi", php_engine::zval::Zval::Long(n)));
        if let Some(code) = &s.exec_run {
            vm.repl_eval_named(code.as_bytes(), b"Command line run code");
        } else if let Some(f) = &s.script_file {
            vm.run_main_in_request(f);
        }
        finish_iteration(&mut vm);
    }
    if let Some(code) = &s.exec_end {
        vm.repl_eval_named(code.as_bytes(), b"Command line end code");
        finish_iteration(&mut vm);
    }
    vm.shutdown();
    vm.sapi_pager_flush();
    ExitCode::from(vm.exit_status as u8)
}

/// `zend_eval_string_ex(..., 1)` reports an uncaught exception as a fatal
/// error; `exit`/`die` only unwinds the current snippet, so the loop and the
/// `-E` code still run.
fn finish_iteration(vm: &mut php_engine::Vm) {
    if vm.exception.is_some() {
        vm.uncaught_exception_with(php_engine::vm::errors::E::ERROR);
    }
    vm.exiting = false;
    vm.bailout = false;
}
