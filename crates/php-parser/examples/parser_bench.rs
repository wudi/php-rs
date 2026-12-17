//! Run with cargo run --release -p php-parser --example parser_bench -- FILE.php ...
//! Each pass processes all files from memory and drops the results.
use std::hint::black_box;
use std::time::{Duration, Instant};

fn measure(name: &str, bytes: usize, mut pass: impl FnMut()) {
    pass();
    let start = Instant::now();
    let mut rounds = 0;
    while start.elapsed() < Duration::from_millis(150) {
        pass();
        rounds += 1;
    }
    let seconds = start.elapsed().as_secs_f64() / f64::from(rounds);
    println!(
        "{name:12} {:10.2} us/pass  {:8.2} MiB/s",
        seconds * 1e6,
        bytes as f64 / (1024.0 * 1024.0 * seconds)
    );
}

fn main() {
    let files: Vec<_> = std::env::args_os()
        .skip(1)
        .map(|path| {
            let src = std::fs::read(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
            let (tokens, errors) = php_lexer::tokenize_and_errors(&src, true);
            php_parser::parse_tokens(&src, &tokens, errors)
                .unwrap_or_else(|e| panic!("{path:?}: {e:?}"));
            (src, tokens)
        })
        .collect();
    assert!(!files.is_empty(), "supply one or more PHP files");
    let bytes = files.iter().map(|(src, _)| src.len()).sum();
    let tokens: usize = files.iter().map(|(_, tokens)| tokens.len()).sum();
    println!("{} files, {bytes} bytes, {tokens} tokens", files.len());
    measure("lex", bytes, || {
        for (src, _) in &files {
            black_box(php_lexer::tokenize_and_errors(src, true));
        }
    });
    measure("check", bytes, || {
        for (src, _) in &files {
            php_parser::check(black_box(src)).unwrap();
        }
    });
    measure("parse_tokens", bytes, || {
        for (src, tokens) in &files {
            black_box(php_parser::parse_tokens(src, tokens, Vec::new()).unwrap());
        }
    });
    measure("parse", bytes, || {
        for (src, _) in &files {
            black_box(php_parser::parse(src).unwrap());
        }
    });
}
