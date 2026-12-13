//! `php-rs`'s command line, described for clap.
//!
//! Every option keeps the meaning it has in `sapi/cli/php_cli.c`'s option
//! table. clap only *parses*; the order-dependent mode rules (which options
//! conflict, and which of `-l`/`-s`/`-w` wins) stay in [`crate::direct`],
//! which replays the occurrences in the order they appeared.
//!
//! Deliberate divergences from `php_cli.c`: a bad option or a missing option
//! argument is reported by clap and exits 2 (php prints usage and exits 1),
//! and `-h`/`--help` prints clap's help.

use clap::builder::BoolishValueParser;
use clap::{ArgAction, ArgMatches, CommandFactory, FromArgMatches, Parser};

/// A PHP 8.5 interpreter.
#[derive(Parser, Debug)]
#[command(name = "php-rs", disable_version_flag = true)]
pub struct Cli {
    /// Run as interactive shell
    #[arg(short = 'a', action = ArgAction::Append, num_args = 0,
          value_parser = BoolishValueParser::new(), default_missing_value = "true")]
    pub interactive: Vec<bool>,

    /// Show information about one loaded extension
    #[arg(long = "ri", visible_alias = "rextinfo", value_name = "extension")]
    pub extension_info: Option<String>,

    /// Show information about a function or method
    #[arg(long = "rf", visible_alias = "rfunction", value_name = "name")]
    pub reflection_function: Option<String>,

    /// Show information about a class
    #[arg(long = "rc", visible_alias = "rclass", value_name = "name")]
    pub reflection_class: Option<String>,

    /// Show information about an extension
    #[arg(long = "re", visible_alias = "rextension", value_name = "name")]
    pub reflection_extension: Option<String>,

    /// Show information about a Zend extension
    #[arg(long = "rz", visible_alias = "rzendextension", value_name = "name")]
    pub reflection_zend_extension: Option<String>,

    /// Show the configuration file path, or non-default INI settings with `--ini=diff`
    #[arg(
        long = "ini",
        value_name = "diff",
        num_args = 0..=1,
        default_missing_value = "",
        require_equals = true
    )]
    pub show_ini: Option<String>,

    /// No configuration (ini) files will be used
    #[arg(short = 'n', long = "no-php-ini", action = ArgAction::Append, num_args = 0,
          value_parser = BoolishValueParser::new(), default_missing_value = "true")]
    pub no_ini: Vec<bool>,

    /// Syntax check only (lint)
    #[arg(short = 'l', action = ArgAction::Append, num_args = 0,
          value_parser = BoolishValueParser::new(), default_missing_value = "true")]
    pub lint: Vec<bool>,

    /// Output HTML syntax highlighted source
    #[arg(short = 's', action = ArgAction::Append, num_args = 0,
          value_parser = BoolishValueParser::new(), default_missing_value = "true")]
    pub highlight: Vec<bool>,

    /// Output source with stripped comments and whitespace
    #[arg(short = 'w', action = ArgAction::Append, num_args = 0,
          value_parser = BoolishValueParser::new(), default_missing_value = "true")]
    pub strip: Vec<bool>,

    /// Hide any passed arguments from external tools
    #[arg(short = 'H', action = ArgAction::Append, num_args = 0,
          value_parser = BoolishValueParser::new(), default_missing_value = "true")]
    pub hide: Vec<bool>,

    /// PHP information
    #[arg(short = 'i', action = ArgAction::Append, num_args = 0,
          value_parser = BoolishValueParser::new(), default_missing_value = "true")]
    pub info: Vec<bool>,

    /// Show compiled in modules
    #[arg(short = 'm', action = ArgAction::Append, num_args = 0,
          value_parser = BoolishValueParser::new(), default_missing_value = "true")]
    pub modules: Vec<bool>,

    /// Version number
    #[arg(short = 'v', long = "version", action = ArgAction::Append, num_args = 0,
          value_parser = BoolishValueParser::new(), default_missing_value = "true")]
    pub version: Vec<bool>,

    /// Define INI entry <name> with value <value> (value defaults to 1)
    #[arg(
        short = 'd',
        value_name = "name[=value]",
        action = ArgAction::Append,
        allow_hyphen_values = true
    )]
    pub define: Vec<String>,

    /// Parse and execute <file>
    #[arg(
        short = 'f',
        value_name = "file",
        action = ArgAction::Append,
        allow_hyphen_values = true
    )]
    pub script: Vec<String>,

    /// Run PHP <code> without using script tags <?..?>
    #[arg(
        short = 'r',
        value_name = "code",
        action = ArgAction::Append,
        allow_hyphen_values = true
    )]
    pub code: Vec<String>,

    /// Run PHP <code> for every input line
    #[arg(
        short = 'R',
        value_name = "code",
        action = ArgAction::Append,
        allow_hyphen_values = true
    )]
    pub run_code: Vec<String>,

    /// Parse and execute <file> for every input line
    #[arg(
        short = 'F',
        value_name = "file",
        action = ArgAction::Append,
        allow_hyphen_values = true
    )]
    pub run_file: Vec<String>,

    /// Run PHP <code> before processing input lines
    #[arg(
        short = 'B',
        value_name = "code",
        action = ArgAction::Append,
        allow_hyphen_values = true
    )]
    pub begin_code: Vec<String>,

    /// Run PHP <code> after processing all input lines
    #[arg(
        short = 'E',
        value_name = "code",
        action = ArgAction::Append,
        allow_hyphen_values = true
    )]
    pub end_code: Vec<String>,

    /// Look for php.ini file in this directory (accepted, not used)
    #[arg(short = 'c', value_name = "path")]
    pub ini_path: Option<String>,

    /// Run with built-in web server
    #[arg(short = 'S', value_name = "addr:port")]
    pub server: Option<String>,

    /// Specify document root <docroot> for built-in web server
    #[arg(short = 't', value_name = "docroot")]
    pub docroot: Option<String>,

    /// Accepted and ignored, as in php
    #[arg(short = 'C', action = ArgAction::Append, num_args = 0,
          value_parser = BoolishValueParser::new(), default_missing_value = "true")]
    pub no_chdir: Vec<bool>,

    /// Accepted and ignored, as in php
    #[arg(short = 'q', action = ArgAction::Append, num_args = 0,
          value_parser = BoolishValueParser::new(), default_missing_value = "true")]
    pub no_headers: Vec<bool>,

    /// Accepted and ignored, as in php
    #[arg(short = 'e', action = ArgAction::Append, num_args = 0,
          value_parser = BoolishValueParser::new(), default_missing_value = "true")]
    pub extended_info: Vec<bool>,

    /// Execute <file> (php-rs's runner)
    #[arg(long = "run", value_name = "file")]
    pub run: Option<String>,

    /// Native binary symbol index (.phprs-idx) for built-in autoloading
    #[arg(long = "index", value_name = "file")]
    pub index: Option<String>,

    /// Super Preload script: execute once per worker and hydrate pre-linked snapshot per request
    #[arg(long = "preload", value_name = "file")]
    pub preload: Option<String>,

    /// Print Super Preload capture and hydration statistics to stderr
    #[arg(long = "preload-stats", action = ArgAction::SetTrue)]
    pub preload_stats: bool,

    /// Package-level capability sandbox policy JSON
    #[arg(long = "policy", value_name = "file")]
    pub policy: Option<String>,

    /// Enable process-shared cross-worker native memory store (phprs_shared_*)
    #[arg(long = "shared-store", action = ArgAction::SetTrue)]
    pub shared_store: bool,

    /// Shared memory store budget in MiB (implies --shared-store, default: 64)
    #[arg(long = "shared-store-mb", value_name = "MB")]
    pub shared_store_mb: Option<usize>,

    /// Enable process-shared Tokio async HTTP/1.1 Keep-Alive client pool (phprs_http_*)
    #[arg(long = "http-pool", action = ArgAction::SetTrue)]
    pub http_pool: bool,

    /// Enable in-process asynchronous background PHP task queue (phprs_task_*)
    #[arg(long = "tasks", action = ArgAction::SetTrue)]
    pub tasks: bool,

    /// Background PHP task worker threads (implies --tasks, default: 2)
    #[arg(long = "task-workers", value_name = "N")]
    pub task_workers: Option<usize>,

    /// Enable persistent PDO connection pool telemetry & management builtins (phprs_pdo_pool_*)
    #[arg(long = "pdo-pool", action = ArgAction::SetTrue)]
    pub pdo_pool: bool,

    /// Disable JIT compilation and integer loop batching
    #[arg(long = "no-jit", action = ArgAction::SetTrue)]
    pub no_jit: bool,

    /// Print JIT compilation and execution statistics to stderr
    #[arg(long = "jit-stats", action = ArgAction::SetTrue)]
    pub jit_stats: bool,

    /// Run every --run file on N worker threads
    #[arg(long = "workers", value_name = "N")]
    pub workers: Option<usize>,

    /// Dump the token stream of <file>
    #[arg(long = "tokens", value_name = "file")]
    pub tokens: Option<String>,

    /// Print the AST of <file>
    #[arg(long = "ast", value_name = "file")]
    pub ast: Option<String>,

    /// Syntax check <file> (like php -l)
    #[arg(long = "check", value_name = "file")]
    pub check: Option<String>,

    /// Dump the opcodes of <file>
    #[arg(long = "opcodes", value_name = "file")]
    pub opcodes: Option<String>,

    /// Parse every <files> and report failures
    #[arg(long = "parse-all", value_name = "files", num_args = 1..)]
    pub parse_all: Vec<String>,

    /// Print help
    #[arg(short = '?', hide = true, action = ArgAction::Help)]
    pub question: Option<bool>,

    /// Script file and the arguments passed to it
    #[arg(value_name = "args", trailing_var_arg = true)]
    pub args: Vec<String>,
}

/// Parse the process arguments: clap prints `--help` (exit 0) and its own
/// errors (exit 2) by itself.
///
/// PHP accepts raw argv bytes. Clap rejects non-UTF-8, so lossy conversion
/// keeps `-d extension_dir=a/é/w` (the ISO-8859-1 byte in bug71273) in the
/// option instead of exiting before startup can name the library path.
pub fn parse() -> (Cli, ArgMatches) {
    let args: Vec<String> = std::env::args_os()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let m = Cli::command().get_matches_from(args);
    let cli = Cli::from_arg_matches(&m).expect("clap just validated these arguments");
    (cli, m)
}

/// The mode-deciding options in the order they appeared, as `(option, value)`
/// pairs. clap records one position per occurrence, an attached value
/// (`-dname=value`) and a bundled switch (`-nr`) included, so sorting by it
/// reproduces the sequence `php_getopt` would have walked.
pub fn sequence(m: &ArgMatches) -> Vec<(char, Option<String>)> {
    let mut ev: Vec<(usize, char, Option<String>)> = Vec::new();
    for (id, c) in [
        ("interactive", 'a'),
        ("no_ini", 'n'),
        ("lint", 'l'),
        ("highlight", 's'),
        ("strip", 'w'),
        ("hide", 'H'),
        ("info", 'i'),
        ("modules", 'm'),
        ("version", 'v'),
        ("no_chdir", 'C'),
        ("no_headers", 'q'),
        ("extended_info", 'e'),
    ] {
        for i in m.indices_of(id).into_iter().flatten() {
            ev.push((i, c, None));
        }
    }

    for (id, c) in [
        ("define", 'd'),
        ("script", 'f'),
        ("code", 'r'),
        ("run_code", 'R'),
        ("run_file", 'F'),
        ("begin_code", 'B'),
        ("end_code", 'E'),
    ] {
        let Some(indices) = m.indices_of(id) else {
            continue;
        };
        let values: Vec<String> = m
            .get_many::<String>(id)
            .map(|v| v.cloned().collect())
            .unwrap_or_default();
        for (i, v) in indices.zip(values) {
            ev.push((i, c, Some(v)));
        }
    }
    for (id, c) in [
        ("ini_path", 'c'),
        ("server", 'S'),
        ("docroot", 't'),
        ("extension_info", 'M'),
        ("reflection_function", '\u{10}'),
        ("reflection_class", '\u{11}'),
        ("reflection_extension", '\u{12}'),
        ("reflection_zend_extension", '\u{13}'),
        ("show_ini", '\u{15}'),
    ] {
        if let Some(v) = m.get_one::<String>(id) {
            ev.push((first_index(m, id), c, Some(v.clone())));
        }
    }
    ev.sort_by_key(|(i, _, _)| *i);
    ev.into_iter().map(|(_, c, v)| (c, v)).collect()
}

fn first_index(m: &ArgMatches, id: &str) -> usize {
    m.indices_of(id)
        .and_then(|mut i| i.next())
        .unwrap_or(usize::MAX)
}
