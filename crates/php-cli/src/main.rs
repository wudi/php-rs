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
    let args: Vec<String> = std::env::args().skip(1).collect();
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
        _ => {
            eprintln!("Usage: php-rs --tokens <file>");
            ExitCode::from(1)
        }
    }
}
