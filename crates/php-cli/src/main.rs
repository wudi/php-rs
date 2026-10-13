use std::process::ExitCode;

use php_lexer::tokenize_with;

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
    // php-style leading options: -n (ignored), -d name=value
    let mut ini: Vec<(String, String)> = Vec::new();
    loop {
        match args.first().map(|s| s.as_str()) {
            Some("-n") => {
                args.remove(0);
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
            _ => break,
        }
    }
    let new_vm = || {
        let mut vm = php_engine::Vm::new();
        for (k, v) in &ini {
            php_engine::builtins::errfuncs::startup_ini(&mut vm, k, v);
        }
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
        [flag, path, ..] if flag == "--run" => {
            let mut vm = new_vm();
            vm.argv = args[1..].iter().map(|a| php_engine::zval::ZStr::from(a.as_str())).collect();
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
            vm.argv = args.iter().map(|a| php_engine::zval::ZStr::from(a.as_str())).collect();
            let status = vm.run_main(path);
            ExitCode::from(status as u8)
        }
        [flag, path] if flag == "--run-old" => match std::fs::read(path) {
            Ok(src) => {
                match php_parser::parse(&src)
                    .map_err(|e| format!("Parse error: {} on line {}", e.message, e.line))
                    .map(|prog| {
                        let abs = std::fs::canonicalize(path)
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_else(|_| path.to_string());
                        (prog, abs)
                    })
                    .map(|(prog, abs)| php_compiler::compile_program_in(&prog, &abs))
                {
                    Ok(compiled) => {
                        let mut interp = php_compiler::Interp::new(compiled.main.cv_names.len());
                        interp.entry_file = std::fs::canonicalize(path).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| path.to_string());
                        interp.set_static_base(compiled.next_static_id);
                        interp.load_functions(compiled.functions);
                        interp.load_classes(compiled.classes);
                        interp.load_enums(compiled.enums);
                        interp.load_builtin_classes();
                        interp.load_closures(compiled.closures);
                        interp.run(&compiled.main.ops, &compiled.main.cv_names);
                        use std::io::Write;
                        std::io::stdout().write_all(&interp.output).unwrap();
                        ExitCode::SUCCESS
                    }
                    Err(msg) => {
                        eprintln!("{msg}");
                        ExitCode::from(255)
                    }
                }
            }
            Err(e) => {
                eprintln!("Could not open input file: {path} ({e})");
                ExitCode::from(1)
            }
        },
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
            eprintln!("Usage: php-rs --tokens <file> | php-rs --check <file> | php-rs --ast <file> | php-rs --parse-all <files...>");
            ExitCode::from(1)
        }
    }
}
