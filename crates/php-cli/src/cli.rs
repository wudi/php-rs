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

use clap::{ArgAction, ArgMatches, CommandFactory, FromArgMatches, Parser};

/// A PHP 8.5 interpreter.
#[derive(Parser, Debug)]
#[command(name = "php-rs", disable_version_flag = true)]
pub struct Cli {
    /// Run as interactive shell
    #[arg(short = 'a', overrides_with = "interactive")]
    pub interactive: bool,

    /// No configuration (ini) files will be used
    #[arg(short = 'n', overrides_with = "no_ini")]
    pub no_ini: bool,

    /// Syntax check only (lint)
    #[arg(short = 'l', overrides_with = "lint")]
    pub lint: bool,

    /// Output HTML syntax highlighted source
    #[arg(short = 's', overrides_with = "highlight")]
    pub highlight: bool,

    /// Output source with stripped comments and whitespace
    #[arg(short = 'w', overrides_with = "strip")]
    pub strip: bool,

    /// Hide any passed arguments from external tools
    #[arg(short = 'H', overrides_with = "hide")]
    pub hide: bool,

    /// PHP information
    #[arg(short = 'i', overrides_with = "info")]
    pub info: bool,

    /// Show compiled in modules
    #[arg(short = 'm', overrides_with = "modules")]
    pub modules: bool,

    /// Version number
    #[arg(short = 'v', overrides_with = "version")]
    pub version: bool,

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
    #[arg(short = 'C', hide = true)]
    pub no_chdir: bool,

    /// Accepted and ignored, as in php
    #[arg(short = 'q', hide = true)]
    pub no_headers: bool,

    /// Accepted and ignored, as in php
    #[arg(short = 'e', hide = true)]
    pub extended_info: bool,

    /// Execute <file> (php-rs's runner)
    #[arg(long = "run", value_name = "file")]
    pub run: Option<String>,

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

    /// Script file and the arguments passed to it
    #[arg(value_name = "args", trailing_var_arg = true)]
    pub args: Vec<String>,
}

/// Parse the process arguments: clap prints `--help` (exit 0) and its own
/// errors (exit 2) by itself.
pub fn parse() -> (Cli, ArgMatches) {
    let m = Cli::command().get_matches();
    let cli = Cli::from_arg_matches(&m).expect("clap just validated these arguments");
    (cli, m)
}

/// The options that decide a mode, in the order they appeared, as
/// `(option, value)` pairs. clap records a position for every occurrence,
/// including an attached value (`-dname=value`) and a bundled flag (`-nr`), so
/// sorting by it reproduces the sequence `php_getopt` would have walked.
pub fn sequence(m: &ArgMatches) -> Vec<(char, Option<String>)> {
    let mut ev: Vec<(usize, char, Option<String>)> = Vec::new();
    let flag = |id: &str, c: char, ev: &mut Vec<_>| {
        if m.get_flag(id) {
            ev.push((first_index(m, id), c, None));
        }
    };
    flag("interactive", 'a', &mut ev);
    flag("no_ini", 'n', &mut ev);
    flag("lint", 'l', &mut ev);
    flag("highlight", 's', &mut ev);
    flag("strip", 'w', &mut ev);
    flag("hide", 'H', &mut ev);
    flag("info", 'i', &mut ev);
    flag("modules", 'm', &mut ev);
    flag("version", 'v', &mut ev);
    flag("no_chdir", 'C', &mut ev);
    flag("no_headers", 'q', &mut ev);
    flag("extended_info", 'e', &mut ev);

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
    for (id, c) in [("ini_path", 'c'), ("server", 'S'), ("docroot", 't')] {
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
