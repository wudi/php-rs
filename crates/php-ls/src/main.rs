use std::process::ExitCode;

use clap::Parser;
use lsp_server::Connection;

/// PHP language server.
///
/// Speaks LSP over stdin/stdout; all diagnostics and logs go to stderr.
#[derive(Debug, Parser)]
#[command(name = "php-ls", version, about)]
struct Args {
    /// Communicate over stdin/stdout (the only transport; accepted for
    /// compatibility with editor configurations that pass it).
    #[arg(long)]
    stdio: bool,
}

fn main() -> ExitCode {
    let _args = Args::parse();

    let (connection, io_threads) = Connection::stdio();
    // Parsing is recursive and a stack overflow aborts the process, so the
    // loop runs on a stack large enough for deeply nested PHP.
    let result = std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || php_ls::run(connection))
        .expect("spawn the server thread")
        .join()
        .unwrap_or_else(|_| Err("server thread panicked".into()));
    match result {
        Ok(()) => {
            let _ = io_threads.join();
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("php-ls: {err}");
            ExitCode::FAILURE
        }
    }
}
