//! `php -r <code>`: run code without script tags.
//!
//! This is a port of the parts of `sapi/cli/php_cli.c` the mode needs:
//! `main()`'s option pre-scan (`-h`, unknown options, and the `-i`/`-m`/`-v`
//! stop), `do_cli()`'s mode table with its conflict messages (`case 'r'` at
//! :738), and the direct-code path (`zend_eval_string_ex` at :990).
//!
//! The scan only takes over when `-r` is among the leading options, or when
//! the mode table itself reports an error, so every other invocation keeps
//! php-rs's own argument handling.

use std::process::ExitCode;

use php_engine::zval::ZStr;

/// `php_cli_usage()`; the reference names the program `php`.
const USAGE: &str = include_str!("usage.txt");

const CONFLICT: &str = "Either execute direct code, process stdin or use a file.";
const RF_ONCE: &str = "You can use -R or -F only once.";
const F_ONCE: &str = "You can use -f only once.";
const R_ONCE: &str = "You can use -r only once.";
const B_ONCE: &str = "You can use -B only once.";
const E_ONCE: &str = "You can use -E only once.";
const HIGHLIGHT_FILES: &str = "Source highlighting only works for files.";
const STRIP_FILES: &str = "Source stripping only works for files.";

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Standard,
    Direct,
    Stdin,
    Lint,
    Highlight,
    Strip,
}

/// What main()'s pre-scan does at the first option it rejects.
enum Pre {
    /// `-h` / `-?`: print usage and exit 0
    Help,
    /// an unknown option or a missing argument: message, usage, exit 1
    Invalid { line: String, long: bool },
}

#[derive(Default)]
struct Scan {
    mode: Option<Mode>,
    interactive: bool,
    direct: Option<String>,
    script_file: Option<String>,
    exec_run: Option<String>,
    exec_begin: Option<String>,
    exec_end: Option<String>,
    ini: Vec<(String, String)>,
    hide: bool,
    server: bool,
    info: bool,
    param_error: Option<&'static str>,
    pre: Option<Pre>,
    pre_done: bool,
    saw_r: bool,
}

impl Scan {
    fn mode(&self) -> Mode {
        self.mode.unwrap_or(Mode::Standard)
    }

    fn opt(&mut self, c: char, arg: Option<String>) {
        match c {
            'a' => {
                if !self.interactive {
                    if self.mode() != Mode::Standard {
                        self.param_error = Some(CONFLICT);
                        return;
                    }
                    self.interactive = true;
                }
            }
            'C' | 'q' | 'e' | 'n' | 'c' | 't' => {}
            'd' => {
                if let Some(kv) = arg {
                    let (k, v) = kv.split_once('=').unwrap_or((kv.as_str(), "1"));
                    self.ini.push((k.to_string(), v.to_string()));
                }
            }
            'F' => {
                if self.mode() == Mode::Stdin {
                    if self.exec_run.is_some() || self.script_file.is_some() {
                        self.param_error = Some(RF_ONCE);
                        return;
                    }
                } else if self.mode() != Mode::Standard {
                    self.param_error = Some(CONFLICT);
                    return;
                }
                self.mode = Some(Mode::Stdin);
                self.script_file = arg;
            }
            'f' => {
                if matches!(self.mode(), Mode::Direct | Mode::Stdin) {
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
                if self.mode() == Mode::Standard {
                    self.mode = Some(Mode::Lint);
                }
            }
            'r' => {
                self.saw_r = true;
                if self.mode() == Mode::Direct {
                    if self.direct.is_some() || self.script_file.is_some() {
                        self.param_error = Some(R_ONCE);
                        return;
                    }
                } else if self.mode() != Mode::Standard || self.interactive {
                    self.param_error = Some(CONFLICT);
                    return;
                }
                self.mode = Some(Mode::Direct);
                self.direct = arg;
            }
            'R' => {
                if self.mode() == Mode::Stdin {
                    if self.exec_run.is_some() || self.script_file.is_some() {
                        self.param_error = Some(RF_ONCE);
                        return;
                    }
                } else if self.mode() != Mode::Standard {
                    self.param_error = Some(CONFLICT);
                    return;
                }
                self.mode = Some(Mode::Stdin);
                self.exec_run = arg;
            }
            'B' => {
                if self.mode() == Mode::Stdin {
                    if self.exec_begin.is_some() {
                        self.param_error = Some(B_ONCE);
                        return;
                    }
                } else if self.mode() != Mode::Standard || self.interactive {
                    self.param_error = Some(CONFLICT);
                    return;
                }
                self.mode = Some(Mode::Stdin);
                self.exec_begin = arg;
            }
            'E' => {
                if self.mode() == Mode::Stdin {
                    if self.exec_end.is_some() {
                        self.param_error = Some(E_ONCE);
                        return;
                    }
                } else if self.mode() != Mode::Standard || self.interactive {
                    self.param_error = Some(CONFLICT);
                    return;
                }
                self.mode = Some(Mode::Stdin);
                self.exec_end = arg;
            }
            's' => {
                if matches!(self.mode(), Mode::Direct | Mode::Stdin) {
                    self.param_error = Some(HIGHLIGHT_FILES);
                    return;
                }
                self.mode = Some(Mode::Highlight);
            }
            'w' => {
                if matches!(self.mode(), Mode::Direct | Mode::Stdin) {
                    self.param_error = Some(STRIP_FILES);
                    return;
                }
                self.mode = Some(Mode::Strip);
            }
            'H' => self.hide = true,
            'i' | 'm' | 'v' => self.info = true,
            'S' => self.server = true,
            _ => {}
        }
    }

    /// main()'s pre-scan stops at the first `-h`, bad option, or `-i`/`-m`/`-v`.
    fn pre(&mut self, p: Pre) {
        if !self.pre_done {
            self.pre_done = true;
            self.pre = Some(p);
        }
    }

    /// The pre-scan's verdict, then do_cli's: `-h`, `-i`/`-m`/`-v`, the server,
    /// a mode conflict, and finally direct execution.
    fn finish(self, end: usize, args: &[String]) -> Option<ExitCode> {
        match self.pre {
            Some(Pre::Help) => {
                print!("{USAGE}");
                return Some(ExitCode::SUCCESS);
            }
            Some(Pre::Invalid { line, long }) => {
                // `--name` belongs to php-rs, which has no such long options
                if !self.saw_r && long {
                    return None;
                }
                eprintln!("{line}");
                print!("{USAGE}");
                return Some(ExitCode::from(1));
            }
            None => {}
        }
        // php-rs prints nothing for -i/-m/-v and runs its own server for -S
        if self.info || self.server {
            return None;
        }
        if let Some(m) = self.param_error {
            println!("{m}");
            return Some(ExitCode::from(1));
        }
        if self.interactive {
            // php_cli.c:869 prints the banner before do_repeat, so every mode
            // that reaches it prints one
            match self.mode() {
                Mode::Standard => return Some(run_shell(&self, end, args)),
                // -a -l/-s/-w: the banner, then the mode php-rs does not implement
                _ => {
                    print!("Interactive shell\n\n");
                    return None;
                }
            }
        }
        if self.saw_r && self.mode() == Mode::Direct {
            return Some(run(&self, end, args));
        }
        None
    }
}

/// `php_getopt` (main/getopt.c:55) for the options this mode cares about.
struct Getopt<'a> {
    args: &'a [String],
    ind: usize,
    chr: usize,
    dash: bool,
}

enum Ev {
    Opt {
        id: char,
        arg: Option<String>,
    },
    /// `long` is a `--name`: php-rs reserves that namespace for its own flags
    /// (`--run`, `--tokens`, ...), so those are never reported as PHP's.
    Invalid {
        line: String,
        long: bool,
    },
}

/// 0 = no argument, 1 = required argument (`opt_struct.need_param`).
fn need_param(c: char) -> Option<u8> {
    Some(match c {
        'a' | 'C' | 'e' | 'h' | 'i' | 'l' | 'm' | 'n' | 'q' | 's' | 'w' | '?' | 'v' | 'H' => 0,
        'B' | 'c' | 'd' | 'E' | 'F' | 'f' | 'R' | 'r' | 'S' | 't' => 1,
        _ => return None,
    })
}

impl<'a> Getopt<'a> {
    fn new(args: &'a [String]) -> Getopt<'a> {
        Getopt {
            args,
            ind: 0,
            chr: 0,
            dash: false,
        }
    }

    fn next(&mut self) -> Option<Ev> {
        let len = self.args.len();
        if self.ind >= len {
            return None;
        }
        let cur = self.args[self.ind].clone();
        let b = cur.as_bytes();
        if !self.dash {
            if b.first() != Some(&b'-') || b.len() == 1 {
                // a non-option, or "-" (the stdin marker): parsing stops here
                return None;
            }
        }
        if b[0] == b'-' && b[1] == b'-' {
            if b.len() == 2 {
                self.ind += 1;
                return None;
            }
            // No long spelling is recognized here: php-rs reserves `--run` for
            // its own file runner, and the rest are options php-rs lacks.
            let argn = self.ind + 1;
            self.ind += 1;
            return Some(Ev::Invalid {
                line: format!(
                    "Error in argument {argn}, char {}: no argument for option -",
                    self.chr + 1
                ),
                long: true,
            });
        }
        if !self.dash {
            self.dash = true;
            self.chr = 1;
        }
        if b[self.chr] == b':' {
            let argn = self.ind + 1;
            let chr = self.chr + 1;
            self.dash = false;
            self.ind += 1;
            return Some(Ev::Invalid {
                line: format!("Error in argument {argn}, char {chr}: : in flags"),
                long: false,
            });
        }
        let c = b[self.chr] as char;
        let Some(need) = need_param(c) else {
            let argn = self.ind + 1;
            let chr = self.chr + 1;
            let line = format!("Error in argument {argn}, char {chr}: option not found {c}");
            if self.chr + 1 == b.len() {
                self.dash = false;
                self.ind += 1;
            } else {
                self.chr += 1;
            }
            return Some(Ev::Invalid { line, long: false });
        };
        let start = 1 + self.chr;
        if need == 1 {
            self.dash = false;
            if start >= b.len() {
                let argn = self.ind + 1;
                let chr = self.chr + 1;
                self.ind += 1;
                if self.ind == len {
                    return Some(Ev::Invalid {
                        line: format!(
                            "Error in argument {argn}, char {chr}: no argument for option {c}"
                        ),
                        long: false,
                    });
                }
                let arg = self.args[self.ind].clone();
                self.ind += 1;
                return Some(Ev::Opt {
                    id: c,
                    arg: Some(arg),
                });
            }
            let arg = if b[start] == b'=' {
                cur[start + 1..].to_string()
            } else {
                cur[start..].to_string()
            };
            self.ind += 1;
            return Some(Ev::Opt {
                id: c,
                arg: Some(arg),
            });
        }
        if self.chr + 1 == b.len() {
            self.dash = false;
            self.ind += 1;
        } else {
            self.chr += 1;
        }
        Some(Ev::Opt { id: c, arg: None })
    }
}

/// Run `-r` if it is present. `None` means "not direct code": the caller's
/// normal argument handling applies.
pub fn try_run(args: &[String]) -> Option<ExitCode> {
    let mut s = Scan::default();
    let mut g = Getopt::new(args);
    let end = loop {
        match g.next() {
            None => break g.ind,
            Some(Ev::Invalid { line, long }) => s.pre(Pre::Invalid { line, long }),
            Some(Ev::Opt { id: 'h' | '?', .. }) => s.pre(Pre::Help),
            Some(Ev::Opt {
                id: 'i' | 'm' | 'v',
                ..
            }) => {
                s.info = true;
                s.pre_done = true;
            }
            Some(Ev::Opt { id, arg }) => s.opt(id, arg),
        }
    };
    s.finish(end, args)
}

fn run(s: &Scan, end: usize, args: &[String]) -> ExitCode {
    // `-H` zeroes every argv entry before execution, including the code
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
        .chain(args[end..].iter().cloned())
        .map(|a| ZStr::from(a.as_str()))
        .collect();
    vm.script_filename = Some(ZStr::from(script_filename));
    ExitCode::from(vm.run_direct(&code) as u8)
}

/// `php -a` (php_cli.c:869-962): the banner, the optional script whose
/// presence only fills the superglobals, then the interactive shell.
fn run_shell(s: &Scan, end: usize, args: &[String]) -> ExitCode {
    use std::io::Write;

    print!("Interactive shell\n\n");
    let _ = std::io::stdout().flush();
    // `script_file = argv[php_optind]` unless -f set it or the previous
    // argument was the `--` separator
    let mut script = s.script_file.clone();
    let mut rest = end;
    if end < args.len() && script.is_none() && !(end > 0 && args[end - 1] == "--") {
        script = Some(args[end].clone());
        rest = end + 1;
    }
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
        .chain(args[rest..].iter().cloned())
        .map(|a| ZStr::from(a.as_str()))
        .collect();
    vm.script_filename = Some(ZStr::from(script.unwrap_or_default()));
    vm.repl_start();
    php_engine::builtins::readline::cli_shell_run(&mut vm);
    vm.shutdown();
    // request shutdown's output still runs through the shell's write hook
    vm.sapi_pager_flush();
    ExitCode::from(vm.exit_status as u8)
}
