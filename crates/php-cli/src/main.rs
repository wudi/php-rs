use std::process::ExitCode;

use php_lexer::tokenize_with;

use php_cli::worker;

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

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // php-style leading options: -n (ignored), -d name=value, --workers N,
    // and the built-in server's -S addr:port / -t docroot
    let mut ini: Vec<(String, String)> = Vec::new();
    let mut workers = 0usize;
    let mut listen: Option<String> = None;
    let mut docroot: Option<String> = None;
    loop {
        match args.first().map(|s| s.as_str()) {
            Some("-n") => {
                args.remove(0);
            }
            Some("--workers") if args.len() > 1 => {
                workers = args[1].parse().expect("--workers takes a thread count");
                args.drain(..2);
            }
            Some("-d") if args.len() > 1 => {
                let kv = args.remove(1);
                args.remove(0);
                let (k, v) = kv.split_once('=').unwrap_or((kv.as_str(), "1"));
                ini.push((k.to_string(), v.to_string()));
            }
            Some(s) if s.starts_with("-d") && s.len() > 2 => {
                let kv = args.remove(0)[2..].to_string();
                let (k, v) = kv.split_once('=').unwrap_or((kv.as_str(), "1"));
                ini.push((k.to_string(), v.to_string()));
            }
            Some("-S") if args.len() > 1 => {
                listen = Some(args.remove(1));
                args.remove(0);
            }
            Some(s) if s.starts_with("-S") && s.len() > 2 => {
                listen = Some(args.remove(0)[2..].to_string());
            }
            Some("-t") if args.len() > 1 => {
                docroot = Some(args.remove(1));
                args.remove(0);
            }
            Some(s) if s.starts_with("-t") && s.len() > 2 => {
                docroot = Some(args.remove(0)[2..].to_string());
            }
            _ => break,
        }
    }
    if let Some(addr) = listen {
        return serve(&addr, docroot, args.first().cloned(), ini);
    }
    let new_vm = || {
        let mut vm = php_engine::Vm::new();
        // Zend applies ini values in registration order, not in `-d` order:
        // max_memory_limit is registered just before memory_limit and caps it,
        // and the mbstring handlers run before internal_encoding
        let rank = |k: &str| match k.trim() {
            "max_memory_limit" => 0,
            // core's handlers run before mbstring's, so error_reporting is
            // already in effect when they warn
            "error_reporting" => 1,
            "mbstring.detect_order" | "mbstring.http_input" | "mbstring.http_output" => 2,
            "mbstring.internal_encoding" => 4,
            _ => 3,
        };
        let mut ordered: Vec<&(String, String)> = ini.iter().collect();
        // ext/session's handlers run in registration order, which decides the
        // order of its deprecations
        ordered.sort_by_key(|(k, _)| {
            (
                rank(k),
                php_engine::builtins::session::ini_rank(k.trim()).unwrap_or(0),
            )
        });
        for (k, v) in ordered {
            php_engine::builtins::errfuncs::startup_ini(&mut vm, k, v);
        }
        php_engine::builtins::errfuncs::startup_ini_finish(&mut vm);
        vm
    };
    match args.as_slice() {
        [flag, path] if flag == "--tokens" => match std::fs::read(path) {
            Ok(src) => {
                // short_open_tag=1 is PHP's built-in default (what `php -n` uses)
                for t in tokenize_with(&src, true) {
                    println!("{}\t{}\t{}", t.line, t.kind.name(), escape(t.text(&src)));
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("Could not open input file: {path} ({e})");
                ExitCode::from(1)
            }
        },
        // each path is one request on the pool; output is printed in order
        [flag, paths @ ..] if flag == "--run" && workers > 0 => {
            use std::io::Write;
            let jobs: Vec<worker::Job> = paths
                .iter()
                .map(|p| worker::Job {
                    path: p.clone(),
                    argv: vec![p.clone()],
                    ini: ini.clone(),
                })
                .collect();
            let outcomes = worker::Pool::new(workers.min(jobs.len().max(1))).run_all(&jobs);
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
            ExitCode::from(status as u8)
        }
        [flag, path, ..] if flag == "--run" => {
            let mut vm = new_vm();
            // `-f file -- args` consumes the `--` (php_cli.c:788)
            let mut rest = args.get(2..).unwrap_or_default();
            if rest.first().is_some_and(|a| a == "--") {
                rest = &rest[1..];
            }
            vm.argv = std::iter::once(path)
                .chain(rest.iter())
                .map(|a| php_engine::zval::ZStr::from(a.as_str()))
                .collect();
            let status = vm.run_main(path);
            ExitCode::from(status as u8)
        }
        [flag, path] if flag == "--opcodes" => {
            let mut vm = php_engine::Vm::new();
            print!("{}", vm.dump_file(path));
            ExitCode::SUCCESS
        }
        [path, ..] if !path.starts_with("--") => {
            let mut vm = new_vm();
            vm.argv = args
                .iter()
                .map(|a| php_engine::zval::ZStr::from(a.as_str()))
                .collect();
            let status = vm.run_main(path);
            ExitCode::from(status as u8)
        }
        [flag, path] if flag == "--check" => match std::fs::read(path) {
            Ok(src) => match php_parser::check(&src) {
                Ok(()) => {
                    println!("No syntax errors detected in {path}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    println!("Parse error: {} in {path} on line {}", e.message, e.line);
                    ExitCode::from(255)
                }
            },
            Err(e) => {
                eprintln!("Could not open input file: {path} ({e})");
                ExitCode::from(1)
            }
        },
        [flag, path] if flag == "--ast" => match std::fs::read(path) {
            Ok(src) => match php_parser::parse(&src) {
                Ok(prog) => {
                    println!("{prog:#?}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    println!("Parse error: {} in {path} on line {}", e.message, e.line);
                    ExitCode::from(255)
                }
            },
            Err(e) => {
                eprintln!("Could not open input file: {path} ({e})");
                ExitCode::from(1)
            }
        },
        [flag, paths @ ..] if flag == "--parse-all" => {
            // parse every file; report failures (used for corpus regression runs)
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
                        println!("FAIL {path}");
                    }
                    Err(_) => {
                        bad += 1;
                        println!("PANIC {path}");
                    }
                }
            }
            println!("accepted {ok}, rejected {bad}");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!(
                "Usage: php-rs --tokens <file> | php-rs --check <file> | php-rs --ast <file> | php-rs --parse-all <files...> | php-rs --workers N --run <files...>"
            );
            ExitCode::from(1)
        }
    }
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
