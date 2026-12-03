#![forbid(unsafe_code)]

#[cfg(target_os = "wasi")]
fn main() -> std::process::ExitCode {
    use php_engine::{RequestGuard, Vm, zval::ZStr};
    use std::io::Read;
    use std::os::wasi::ffi::OsStrExt;
    use std::process::ExitCode;

    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    let (script, code) = match first.as_deref() {
        Some(flag) if flag == "-r" => match args.next() {
            Some(code) => (None, Some(code)),
            None => {
                eprintln!("Usage: php-rs-wasi [-r code | script.php] [--] [args...]");
                return ExitCode::from(1);
            }
        },
        Some(flag) if flag == "--" => (None, None),
        _ => (first, None),
    };

    let _request = RequestGuard::begin();
    let mut vm = Vm::new();
    php_engine::builtins::errfuncs::startup_ini_finish(&mut vm);
    vm.argv.push(ZStr::from_slice(
        script
            .as_deref()
            .map_or(b"Standard input code", OsStrExt::as_bytes),
    ));
    let mut args = args.peekable();
    if (script.is_some() || code.is_some()) && args.peek().is_some_and(|arg| arg == "--") {
        args.next();
    }
    vm.argv
        .extend(args.map(|arg| ZStr::from_slice(arg.as_bytes())));
    let status = if let Some(script) = script {
        vm.run_main_path(std::path::Path::new(&script))
    } else if let Some(code) = code {
        vm.run_direct_bytes(code.as_bytes())
    } else {
        let mut source = Vec::new();
        if let Err(err) = std::io::stdin().read_to_end(&mut source) {
            eprintln!("Error reading standard input: {err}");
            return ExitCode::from(1);
        }
        vm.run_stdin_source(&source)
    };
    // WASI Preview 1 hosts such as Wasmtime accept exit codes from 0 to 125.
    let status = status as u8;
    ExitCode::from(if status < 126 { status } else { 1 })
}

#[cfg(not(target_os = "wasi"))]
fn main() -> std::process::ExitCode {
    eprintln!("Build php-rs-wasi for wasm32-wasip1.");
    std::process::ExitCode::FAILURE
}
