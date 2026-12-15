use std::process::ExitCode;

use php_lexer::tokenize_with;

use php_cli::cli;
use php_cli::direct::{self, Mode};
use php_cli::worker;

mod composer;

/// These replace `println!`/`print!` in the CLI: those panic when the reader
/// closed the pipe; the reference's write fails the same way but its CLI exits
/// 255 without a message.
macro_rules! outln {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        if writeln!(std::io::stdout(), $($arg)*).is_err() {
            std::process::exit(255);
        }
    }};
}
macro_rules! out {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        if write!(std::io::stdout(), $($arg)*).is_err() {
            std::process::exit(255);
        }
    }};
}

/// Escape control characters so one token is exactly one line of output.
fn escape(text: &[u8]) -> String {
    let mut out = String::new();
    for &b in text {
        match b {
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            b'\\' => out.push_str("\\\\"),
            0x20..=0x7e => out.push(b as char),
            _ => out.push_str(&format!("\\x{b:02x}")),
        }
    }
    out
}

#[derive(Clone, Copy)]
enum RuntimeMetricsFormat {
    Text,
    Json,
    Prometheus,
}

struct RuntimeMetricsGuard(Option<RuntimeMetricsFormat>);

impl RuntimeMetricsGuard {
    fn from_cli(cli_opt: Option<&str>) -> Result<Self, String> {
        let env_val = std::env::var("PHPRS_RUNTIME_METRICS").ok();
        let raw = cli_opt.or(env_val.as_deref());
        let Some(raw) = raw else {
            return Ok(Self(None));
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "0" || trimmed.eq_ignore_ascii_case("false") {
            return Ok(Self(None));
        }
        let fmt = if trimmed == "1"
            || trimmed.eq_ignore_ascii_case("true")
            || trimmed.eq_ignore_ascii_case("text")
        {
            RuntimeMetricsFormat::Text
        } else if trimmed.eq_ignore_ascii_case("json") {
            RuntimeMetricsFormat::Json
        } else if trimmed.eq_ignore_ascii_case("prometheus") || trimmed.eq_ignore_ascii_case("prom")
        {
            RuntimeMetricsFormat::Prometheus
        } else {
            return Err(format!(
                "Invalid --runtime-metrics format '{trimmed}' (expected text, json, or prometheus)"
            ));
        };
        Ok(Self(Some(fmt)))
    }
}

impl Drop for RuntimeMetricsGuard {
    fn drop(&mut self) {
        let Some(fmt) = self.0 else {
            return;
        };
        let snap = php_engine::metrics::snapshot();
        match fmt {
            RuntimeMetricsFormat::Text => eprint!("{}", snap.to_text_summary()),
            RuntimeMetricsFormat::Json => eprintln!("{}", snap.to_json()),
            RuntimeMetricsFormat::Prometheus => eprint!("{}", snap.to_prometheus()),
        }
    }
}

fn main() -> ExitCode {
    // Save the argv area for cli_set_process_title() before parsing PHP CLI
    // options or passing arguments to a script.
    php_engine::ps_title::save_ps_args();
    // Self-contained single-file executable probe: must run BEFORE clap parses
    // CLI flags so user arguments like `-v` or `--help` pass straight to `$argv`.
    if let Some(code) = php_cli::bundle::maybe_run_embedded() {
        return code;
    }
    let (cli, matches) = cli::parse();
    let _runtime_metrics_guard = match RuntimeMetricsGuard::from_cli(cli.runtime_metrics.as_deref())
    {
        Ok(g) => g,
        Err(error) => {
            eprintln!("PHP Fatal error: {error}");
            return ExitCode::from(1);
        }
    };
    let seq = cli::sequence(&matches);
    php_cli::configure_ini(&seq);
    if let Err(error) = php_cli::configure_symbol_index(cli.index.as_deref()) {
        eprintln!("PHP Fatal error: {error}");
        return ExitCode::from(1);
    }
    if let Err(error) = php_cli::configure_sandbox(cli.policy.as_deref()) {
        eprintln!("PHP Fatal error: {error}");
        return ExitCode::from(1);
    }
    if let Err(error) = php_cli::configure_preload(cli.preload.as_deref(), cli.preload_stats) {
        eprintln!("PHP Fatal error: {error}");
        return ExitCode::from(1);
    }
    if let Err(error) = php_cli::configure_shared_store(cli.shared_store, cli.shared_store_mb) {
        eprintln!("PHP Fatal error: {error}");
        return ExitCode::from(1);
    }
    php_cli::configure_http_pool(cli.http_pool);
    php_cli::configure_pdo_pool(cli.pdo_pool, None);
    let task_queue_cfg = match php_cli::configure_task_queue(cli.tasks, cli.task_workers) {
        Ok(cfg) => cfg,
        Err(error) => {
            eprintln!("PHP Fatal error: {error}");
            return ExitCode::from(1);
        }
    };
    let startup_ini: Vec<_> = seq
        .iter()
        .take_while(|(option, _)| !matches!(option, 'i' | 'm' | 'v'))
        .filter_map(|(option, value)| {
            if *option != 'd' {
                return None;
            }
            let value = value.as_deref()?;
            let (key, value) = value.split_once('=').unwrap_or((value, "1"));
            Some((key.to_string(), value.to_string()))
        })
        .collect();
    let _native_configuration = match php_cli::native::configure(&startup_ini) {
        Ok(configuration) => configuration,
        Err(error) => {
            eprintln!("PHP Fatal error: Unable to initialize extensions: {error}");
            return ExitCode::from(254);
        }
    };
    let _task_pool = if let Some((queue, n_workers)) = task_queue_cfg {
        match php_cli::tasks::TaskWorkerPool::start(
            queue,
            n_workers,
            startup_ini.clone(),
            std::env::current_dir().ok(),
            php_cli::shared_store(),
            php_cli::http_pool(),
        ) {
            Ok(pool) => Some(pool),
            Err(error) => {
                eprintln!("PHP Fatal error: {error}");
                return ExitCode::from(1);
            }
        }
    } else {
        None
    };

    // Tear down PHP cycles after the execution VM has dropped, while module
    // process state is still owned by the native configuration guard.
    let _request = php_engine::RequestGuard::begin();

    // php_cli.c's first getopt pass returns at the first `-i`/`-v`/`-m`.
    // Later options are not applied, and `--rf`/`--ri` lose to that pass.
    if let Some((c, _)) = seq.iter().find(|(c, _)| matches!(c, 'i' | 'm' | 'v')) {
        return match c {
            'i' => info(&startup_ini),
            'm' => modules(&startup_ini),
            'v' => version(),
            _ => unreachable!(),
        };
    }

    // php_cli.c's do_cli() option table: mode conflicts keep their messages
    let scan = direct::scan(&seq);
    if let Some(msg) = scan.param_error {
        outln!("{msg}");
        return ExitCode::from(1);
    }

    if scan.mode == Mode::Standard
        && scan.script_file.is_none()
        && !scan.interactive
        && cli.server.is_none()
        && cli.run.is_none()
        && cli.tokens.is_none()
        && cli.opcodes.is_none()
        && cli.check.is_none()
        && cli.ast.is_none()
        && cli.parse_all.is_empty()
    {
        if let Some(status) =
            php_cli::bundle::dispatch(cli.args.iter().map(std::ffi::OsString::from))
        {
            return status;
        }
        if let Some(status) =
            php_cli::index::dispatch(cli.args.iter().map(std::ffi::OsString::from))
        {
            return status;
        }
        if let Some(status) = php_cli::serve::dispatch(
            cli.args.iter().map(std::ffi::OsString::from),
            scan.ini.clone(),
        ) {
            return status;
        }
        if let Some(status) = composer::dispatch(cli.args.iter().map(std::ffi::OsString::from)) {
            return status;
        }
    }

    // the built-in server: -S addr:port, -t docroot, an optional router script
    if let Some(addr) = &cli.server {
        return serve(
            addr,
            cli.docroot.clone(),
            cli.args.first().cloned(),
            scan.ini,
        );
    }

    // php-rs's own modes: they run one file and are not part of php's table
    if let Some(path) = &cli.tokens {
        return tokens(path);
    }
    if let Some(first) = &cli.run {
        // each path is one request on the pool; output is printed in order
        if let Some(n) = cli.workers {
            let files: Vec<String> = std::iter::once(first.clone())
                .chain(cli.args.iter().cloned())
                .collect();
            return run_pool(n, &files, &scan.ini);
        }
        let mut vm = php_cli::build_vm(&scan.ini);
        // php_cli.c:788 consumes the `--` that separated the script; clap
        // already did, so every remaining argument belongs to the script
        vm.argv = std::iter::once(first.clone())
            .chain(cli.args.iter().cloned())
            .map(|a| php_engine::zval::ZStr::from(a.as_str()))
            .collect();
        return ExitCode::from(vm.run_main(first) as u8);
    }
    if let Some(path) = &cli.opcodes {
        let mut vm = php_cli::build_vm(&scan.ini);
        out!("{}", vm.dump_file(path));
        return ExitCode::SUCCESS;
    }
    if let Some(path) = &cli.check {
        return check(path, &scan.ini);
    }
    if let Some(path) = &cli.ast {
        return ast(path);
    }
    if !cli.parse_all.is_empty() {
        return parse_all(&cli.parse_all);
    }

    if scan.interactive {
        // php_cli.c:869 prints the banner before do_repeat, so every mode that
        // reaches it prints one
        out!("Interactive shell\n\n");
        #[cfg(feature = "ext-readline")]
        if scan.mode == Mode::Standard {
            return direct::run_shell(&scan, &cli.args);
        }
    }
    match scan.mode {
        Mode::Direct => direct::run_direct(&scan, &cli.args),
        // php_cli.c:1204: `-l` lints `-f <file>` and then every operand until
        // `--`, one line each; the first failure is the exit status
        Mode::Lint => {
            let mut files: Vec<&String> = Vec::new();
            if let Some(f) = &scan.script_file {
                files.push(f);
            }
            files.extend(cli.args.iter().take_while(|a| *a != "--"));
            if files.is_empty() {
                return direct::lint(None, &scan.ini);
            }
            let mut status = ExitCode::SUCCESS;
            for f in files {
                let code = direct::lint(Some(f), &scan.ini);
                if code != ExitCode::SUCCESS {
                    status = code;
                }
            }
            status
        }
        Mode::Stdin => direct::run_stdin(&scan, &cli.args),
        Mode::Highlight => filter_source(true, &scan, &cli.args, &scan.ini),
        Mode::Strip => filter_source(false, &scan, &cli.args, &scan.ini),
        Mode::Reflect => reflect(&scan, &startup_ini),
        Mode::Ini => show_ini(&scan, &seq, &startup_ini),
        Mode::Standard => match &scan.script_file {
            // `-f <file> [args...]`: php_cli.c:1204's `script_file` branch
            Some(path) => run_file(path, &cli.args, &scan.ini),
            // `php -- [args...]`: the token before the next positional is
            // `--`, so it is not the script file (php_cli.c:886).
            None if stdin_after_double_dash() => run_stdin(&cli.args, &scan.ini),
            None => match cli.args.split_first() {
                Some((path, rest)) => run_file(path, rest, &scan.ini),
                None => run_stdin(&[], &scan.ini),
            },
        },
    }
}

/// `argv[php_optind - 1] == "--"` (php_cli.c:890): remaining positionals are
/// script arguments and the program is read from stdin.
fn stdin_after_double_dash() -> bool {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let Some(end) = raw.iter().position(|a| a == "--") else {
        return false;
    };
    let takes_value = |opt: &str| {
        matches!(
            opt,
            "-d" | "-f"
                | "-r"
                | "-R"
                | "-F"
                | "-B"
                | "-E"
                | "-c"
                | "-S"
                | "-t"
                | "--define"
                | "--file"
                | "--run"
                | "--process-code"
                | "--process-file"
                | "--process-begin"
                | "--process-end"
                | "--php-ini"
                | "--server"
                | "--docroot"
                | "--rf"
                | "--rfunction"
                | "--rc"
                | "--rclass"
                | "--re"
                | "--rextension"
                | "--rz"
                | "--rzendextension"
                | "--ri"
                | "--rextinfo"
                | "--repeat"
        )
    };
    let mut i = 0;
    while i < end {
        let arg = &raw[i];
        if takes_value(arg) {
            i += 2;
            continue;
        }
        if arg.starts_with("--") && arg.contains('=') {
            i += 1;
            continue;
        }
        // `-dname=value` carries its own value. A bare short cluster does not.
        if let Some(rest) = arg.strip_prefix('-')
            && rest.len() > 1
            && !rest.starts_with('-')
            && rest.starts_with('d')
        {
            i += 1;
            continue;
        }
        if !arg.starts_with('-') {
            return false;
        }
        i += 1;
    }
    true
}

/// Code on stdin. `args` are `$argv` after `"Standard input code"`.
fn run_stdin(args: &[String], ini: &[(String, String)]) -> ExitCode {
    use std::io::Read;
    let mut source = Vec::new();
    if std::io::stdin().read_to_end(&mut source).is_err() {
        return ExitCode::from(1);
    }
    let mut vm = php_cli::build_vm(ini);
    vm.argv = std::iter::once("Standard input code".to_string())
        .chain(args.iter().cloned())
        .map(|a| php_engine::zval::ZStr::from(a.as_str()))
        .collect();
    ExitCode::from(vm.run_stdin_source(&source) as u8)
}

/// `php-rs <file> [args...]`: the default execution form.
fn run_file(path: &str, rest: &[String], ini: &[(String, String)]) -> ExitCode {
    let mut vm = php_cli::build_vm(ini);
    vm.argv = std::iter::once(path.to_string())
        .chain(rest.iter().cloned())
        .map(|a| php_engine::zval::ZStr::from(a.as_str()))
        .collect();
    ExitCode::from(vm.run_main(path) as u8)
}

fn version() -> ExitCode {
    out!("{}", php_cli::version_banner("cli"));
    ExitCode::SUCCESS
}

/// `-m`: PHP modules followed by engine extensions, sorted like `print_modules`.
fn modules(ini: &[(String, String)]) -> ExitCode {
    let mut text = String::from("[PHP Modules]\n");
    append_module_names(&mut text, false);
    text.push_str("\n[Zend Modules]\n");
    append_module_names(&mut text, true);
    text.push('\n');
    request_output(&text, ini)
}

// Inventory output belongs inside a request: native startup can fail, and its
// shutdown hooks must run after the output, just like php_cli.c's -m/-i paths.
fn request_output(text: &str, ini: &[(String, String)]) -> ExitCode {
    let mut vm = Box::new(php_cli::build_vm(ini));
    let literal = text.replace('\\', "\\\\").replace('\'', "\\'");
    ExitCode::from(vm.run_direct(&format!("echo '{literal}';")) as u8)
}

fn extension_info(name: &str, ini: &[(String, String)]) -> ExitCode {
    let mut vm = Box::new(php_cli::build_vm(ini));
    vm.argv = vec![
        php_engine::zval::ZStr::from("php-rs"),
        php_engine::zval::ZStr::from(name),
    ];
    ExitCode::from(vm.run_direct(r#"try { (new ReflectionExtension($argv[1]))->info(); } catch (ReflectionException $e) { echo "Extension '", $argv[1], "' not present.\n"; exit(1); }"#) as u8)
}

/// `-i`: `php_print_info(PHP_INFO_ALL & ~PHP_INFO_CREDITS)`.
///
/// php_cli.c handles `-i` in the first getopt pass, before it rewrites
/// `php_self`, `script_filename`, or `request_info.argc` (php_cli.c:639).
/// Those stay the static empty strings and argc is still 0, so `$_SERVER`
/// has no argv and the four script names are empty.
fn info(ini: &[(String, String)]) -> ExitCode {
    let mut vm = Box::new(php_cli::build_vm(ini));
    vm.php_self = Some(php_engine::zval::ZStr::empty());
    vm.script_filename = Some(php_engine::zval::ZStr::empty());
    ExitCode::from(vm.run_direct("phpinfo(INFO_ALL & ~INFO_CREDITS);") as u8)
}

/// `--rf`/`--rc`/`--re`/`--rz`/`--ri` (`php_cli.c`'s reflection modes).
fn reflect(scan: &direct::Scan, ini: &[(String, String)]) -> ExitCode {
    let query = scan.query.as_deref().unwrap_or("");
    let Some((kind, what)) = query.split_once(':') else {
        return ExitCode::from(1);
    };
    if kind == "ri" {
        return extension_info(what, ini);
    }
    let mut vm = Box::new(php_cli::build_vm(ini));
    vm.argv = vec![
        php_engine::zval::ZStr::from("php"),
        php_engine::zval::ZStr::from(what),
    ];
    let code = match kind {
        "rf" => {
            r#"try {
    $what = $argv[1];
    if (str_contains($what, "::")) {
        echo ReflectionMethod::createFromMethodName($what), "\n";
    } else {
        echo new ReflectionFunction($what), "\n";
    }
} catch (ReflectionException $e) {
    echo "Exception: ", $e->getMessage(), "\n";
    exit(1);
}"#
        }
        "rc" => {
            r#"try {
    echo new ReflectionClass($argv[1]), "\n";
} catch (ReflectionException $e) {
    echo "Exception: ", $e->getMessage(), "\n";
    exit(1);
}"#
        }
        "re" => {
            r#"try {
    echo new ReflectionExtension($argv[1]), "\n";
} catch (ReflectionException $e) {
    echo "Exception: ", $e->getMessage(), "\n";
    exit(1);
}"#
        }
        "rz" => {
            r#"try {
    echo new ReflectionZendExtension($argv[1]), "\n";
} catch (ReflectionException $e) {
    echo "Exception: ", $e->getMessage(), "\n";
    exit(1);
}"#
        }
        _ => return ExitCode::from(1),
    };
    ExitCode::from(vm.run_direct(code) as u8)
}

/// `--ini` / `--ini=diff` (`PHP_CLI_MODE_SHOW_INI_CONFIG` / `SHOW_INI_DIFF`).
fn show_ini(
    scan: &direct::Scan,
    seq: &[(char, Option<String>)],
    ini: &[(String, String)],
) -> ExitCode {
    if scan.query.as_deref() == Some("diff") {
        return show_ini_diff(ini);
    }
    let ignore = seq.iter().any(|(c, _)| *c == 'n');
    let vm = php_cli::build_vm(ini);
    let config = php_engine::builtins::build_identity::PHP_CONFIG_FILE_PATH;
    outln!("Configuration File (php.ini) Path: \"{config}\"");
    match vm.ini_loaded_file.as_ref() {
        Some(path) => outln!(
            "Loaded Configuration File:         \"{}\"",
            path.to_string_lossy()
        ),
        None => outln!("Loaded Configuration File:         (none)"),
    }
    if ignore {
        outln!("Scan for additional .ini files in: (none)");
    } else if let Some(dir) = std::env::var_os("PHP_INI_SCAN_DIR") {
        let dir = dir.to_string_lossy();
        if dir.is_empty() {
            outln!("Scan for additional .ini files in: (none)");
        } else {
            outln!("Scan for additional .ini files in: \"{dir}\"");
        }
    } else {
        let dir = php_engine::builtins::build_identity::STRINGS
            .iter()
            .find(|(name, _)| *name == "PHP_CONFIG_FILE_SCAN_DIR")
            .map(|(_, value)| *value)
            .unwrap_or("");
        outln!("Scan for additional .ini files in: \"{dir}\"");
    }
    match vm.ini_scanned_files.as_ref() {
        Some(files) => outln!(
            "Additional .ini files parsed:      {}",
            files.to_string_lossy()
        ),
        None => outln!("Additional .ini files parsed:      (none)"),
    }
    ExitCode::SUCCESS
}

/// Module defaults before CLI's hardcoded ini overrides, then the live value.
fn show_ini_diff(ini: &[(String, String)]) -> ExitCode {
    let vm = php_cli::build_vm(ini);
    outln!("Non-default INI settings:");
    let mut names: Vec<String> = vm
        .ini
        .keys()
        .map(|name| String::from_utf8_lossy(name.as_bytes()).into_owned())
        .collect();
    // CLI's hardcoded overrides live in the default table, not as a second value,
    // so the directives they change may be absent from the request map.
    for name in [
        "html_errors",
        "implicit_flush",
        "output_buffering",
        "max_execution_time",
        "max_input_time",
    ] {
        if !names.iter().any(|have| have == name) {
            names.push(name.to_string());
        }
    }
    names.sort_by_key(|name| name.to_ascii_lowercase());
    for name in names {
        let current = vm
            .ini
            .get(name.as_bytes())
            .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
            .or_else(|| {
                php_engine::builtins::errfuncs::ini_default(name.as_bytes()).map(str::to_string)
            });
        let original = match name.as_str() {
            // HARDCODED_INI in php_cli.c changes the value, not the registered default.
            "html_errors" => Some("1"),
            "implicit_flush" => Some("0"),
            "output_buffering" => Some("0"),
            "max_execution_time" => Some("30"),
            "max_input_time" => Some("-1"),
            _ => php_engine::builtins::errfuncs::ini_default(name.as_bytes()),
        };
        if original == current.as_deref() {
            continue;
        }
        outln!(
            "{name}: {} -> {}",
            quoted(original),
            quoted(current.as_deref())
        );
    }
    ExitCode::SUCCESS
}

fn quoted(value: Option<&str>) -> String {
    match value {
        Some(value) => format!("\"{value}\""),
        None => "(none)".to_string(),
    }
}

/// `-s` / `-w`: `highlight` / `strip` over one file, or stdin.
fn filter_source(
    highlight: bool,
    scan: &direct::Scan,
    args: &[String],
    ini: &[(String, String)],
) -> ExitCode {
    let path = scan.script_file.clone().or_else(|| args.first().cloned());
    let src = match &path {
        Some(path) => match std::fs::read(path) {
            Ok(src) => src,
            Err(_) => {
                eprintln!("Could not open input file: {path}");
                return ExitCode::from(1);
            }
        },
        None => {
            use std::io::Read;
            let mut src = Vec::new();
            if std::io::stdin().read_to_end(&mut src).is_err() {
                return ExitCode::from(1);
            }
            src
        }
    };
    let bytes = if highlight {
        let vm = php_cli::build_vm(ini);
        php_engine::builtins::highlight::highlight(&vm, &src)
    } else {
        php_engine::builtins::highlight::strip(&src)
    };
    use std::io::Write;
    if std::io::stdout().write_all(&bytes).is_err() {
        std::process::exit(255);
    }
    ExitCode::SUCCESS
}

fn append_module_names(text: &mut String, engine_only: bool) {
    let registry = php_cli::native::registry();
    let mut names: Vec<_> = registry
        .definitions()
        .iter()
        .filter(|module| !engine_only || module.is_zend_extension)
        .map(|module| module.name)
        .collect();
    // print_modules() sorts case-insensitively
    names.sort_by_key(|n| n.to_ascii_lowercase());
    for name in names {
        text.push_str(name);
        text.push('\n');
    }
}

/// `php-rs --tokens <file>`: one `line<TAB>name<TAB>text` line per token.
fn tokens(path: &str) -> ExitCode {
    match std::fs::read(path) {
        Ok(src) => {
            // short_open_tag=1 is PHP's built-in default (what `php -n` uses)
            for t in tokenize_with(&src, true) {
                outln!("{}\t{}\t{}", t.line, t.kind.name(), escape(t.text(&src)));
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("Could not open input file: {path} ({e})");
            ExitCode::from(1)
        }
    }
}

fn run_pool(n: usize, files: &[String], ini: &[(String, String)]) -> ExitCode {
    use std::io::Write;
    let jobs: Vec<worker::Job> = files
        .iter()
        .map(|p| worker::Job {
            path: p.clone(),
            argv: vec![p.clone()],
            ini: ini.to_vec(),
        })
        .collect();
    let outcomes = worker::Pool::new(n.min(jobs.len().max(1))).run_all(&jobs);
    let mut status = 0;
    let mut stdout = std::io::stdout();
    for o in outcomes {
        let _ = stdout.write_all(&o.output);
        let _ = std::io::stderr().write_all(&o.stderr);
        if status == 0 {
            status = o.status;
        }
    }
    let _ = stdout.flush();
    if php_cli::preload_stats_enabled() {
        let (count, total_us) = php_cli::preload_hydrate_summary();
        if count > 0 {
            eprintln!(
                "[php-rs preload] summary: {count} hydrations, avg {:.1}us/req, total {:.2}ms",
                total_us as f64 / count as f64,
                total_us as f64 / 1000.0
            );
        }
    }
    ExitCode::from(status as u8)
}

/// `php-rs --check <file>`: `php -l`'s accept/reject, one line of output.
/// It runs the full compile stage, so compile-time checks reject a file too.
fn check(path: &str, ini: &[(String, String)]) -> ExitCode {
    match std::fs::read(path) {
        // a missing file is php-rs's own diagnostic, not lint's two lines
        Err(e) => {
            eprintln!("Could not open input file: {path} ({e})");
            ExitCode::from(1)
        }
        Ok(_) => {
            let mut vm = php_cli::build_vm(ini);
            if !vm.start_request() {
                vm.shutdown();
                return ExitCode::from(vm.exit_status as u8);
            }
            let status = vm.lint_file(path);
            if status == 0 {
                vm.output_write(format!("No syntax errors detected in {path}\n").as_bytes());
            } else {
                vm.output_write(format!("Errors parsing {path}\n").as_bytes());
            }
            vm.shutdown();
            ExitCode::from(if status == 0 {
                vm.exit_status as u8
            } else {
                255
            })
        }
    }
}

/// `php-rs --ast <file>`: the parser's debug dump.
fn ast(path: &str) -> ExitCode {
    match std::fs::read(path) {
        Ok(src) => match php_parser::parse(&src) {
            Ok(prog) => {
                outln!("{prog:#?}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                outln!("Parse error: {} in {path} on line {}", e.message, e.line);
                ExitCode::from(255)
            }
        },
        Err(e) => {
            eprintln!("Could not open input file: {path} ({e})");
            ExitCode::from(1)
        }
    }
}

/// `php-rs --parse-all <files...>`: parse every file and report the failures.
fn parse_all(paths: &[String]) -> ExitCode {
    let mut ok = 0;
    let mut bad = 0;
    for path in paths {
        let r = std::panic::catch_unwind(|| {
            let src = std::fs::read(path).ok()?;
            php_parser::parse(&src).ok()
        });
        match r {
            Ok(Some(_)) => ok += 1,
            Ok(None) => {
                bad += 1;
                outln!("FAIL {path}");
            }
            Err(_) => {
                bad += 1;
                outln!("PANIC {path}");
            }
        }
    }
    outln!("accepted {ok}, rejected {bad}");
    ExitCode::SUCCESS
}

/// `do_cli_server` (sapi/cli/php_cli_server.c:2823): bind, print the startup
/// line, then serve until the process is killed.
fn serve(
    addr: &str,
    docroot: Option<String>,
    router: Option<String>,
    ini: Vec<(String, String)>,
) -> ExitCode {
    let docroot = match docroot {
        Some(d) => {
            let p = std::path::Path::new(&d);
            if !p.exists() {
                eprintln!("Directory {d} does not exist.");
                return ExitCode::from(1);
            }
            if !p.is_dir() {
                eprintln!("{d} is not a directory.");
                return ExitCode::from(1);
            }
            p.to_path_buf()
        }
        None => std::env::current_dir().unwrap_or_default(),
    };
    let server = match php_cli::server::Server::new(addr, docroot, router, ini) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[{time}] {e}", time = php_cli::server::log_time());
            return ExitCode::from(1);
        }
    };
    eprintln!(
        "[{time}] {line}",
        time = php_cli::server::log_time(),
        line = server.startup_line()
    );
    server.run();
    ExitCode::SUCCESS
}
