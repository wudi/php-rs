//! `php-fpm`: the FastCGI process manager front end. Same crates as `php-rs`,
//! different SAPI (`fpm-fcgi`) and a master/worker-thread shape.

fn main() -> std::process::ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    std::process::ExitCode::from(php_cli::fpm::main(&argv) as u8)
}
