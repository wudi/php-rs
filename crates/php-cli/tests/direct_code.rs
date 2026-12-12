//! `php -r <code>`: byte-for-byte against `/opt/homebrew/bin/php -n`.
//!
//! Every expected string below was measured from the reference with `-n`, so
//! the test needs no reference binary and no fixture files (the two cases that
//! need a script write it into a scratch directory).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_php-rs");

const CONFLICT: &str = "Either execute direct code, process stdin or use a file.\n";

/// A scratch directory unique to this process and test, in canonical form so
/// `__DIR__` (which is `getcwd()`) can be predicted.
fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("php-rs-direct-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::canonicalize(&d).unwrap()
}

fn run_in(dir: Option<&Path>, args: &[&str]) -> (String, String, i32) {
    let mut cmd = Command::new(BIN);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(d) = dir {
        cmd.current_dir(d);
    }
    let out = cmd.output().expect("failed to run php-rs");
    (
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
        out.status.code().unwrap_or(-1),
    )
}

fn run(args: &[&str]) -> (String, String, i32) {
    run_in(None, args)
}

#[track_caller]
fn check(got: (String, String, i32), out: &str, err: &str, code: i32) {
    assert_eq!(got.0, out, "stdout");
    assert_eq!(got.1, err, "stderr");
    assert_eq!(got.2, code, "exit code");
}

#[test]
fn code_runs_without_script_tags() {
    check(run(&["-n", "-r", "echo 1;"]), "1", "", 0);
}

#[cfg(all(
    feature = "jit",
    any(
        all(target_arch = "aarch64", any(target_os = "macos", target_os = "linux")),
        all(target_arch = "x86_64", target_os = "linux")
    )
))]
#[test]
fn native_loop_function_reports_the_soft_timeout() {
    let code = r#"
        function spin(int $limit, int $value): int {
            for ($index = 0; $index < $limit; ++$index) {
                $value = ($value * 1664525 + 1013904223) & 2147483647;
                if ($value & 8) {
                    $value ^= $index & 1023;
                }
            }
            return $value;
        }
        $spin = 'spin';
    "#;
    let jit_command = || {
        let mut command = Command::new(BIN);
        // Coverage collection disables the opcode paths this test exercises.
        command
            .args([
                "-n",
                "-d",
                "pcov.enabled=0",
                "-d",
                "xdebug.mode=off",
                "--jit-stats",
            ])
            .env_remove("PCOV_ENABLED")
            .env_remove("XDEBUG_MODE")
            .env("PHPRS_JIT", "1")
            .env("PHPRS_NATIVE_JIT", "1");
        command
    };
    let cold = jit_command()
        .args(["-r", &format!("{code} echo $spin(3, 123);")])
        .output()
        .expect("run a short loop function");
    assert!(cold.status.success(), "{cold:?}");
    let diagnostics = String::from_utf8(cold.stderr).unwrap();
    assert!(diagnostics.contains("func_entries=1"), "{diagnostics}");
    assert!(
        diagnostics.contains("native_func_entries=0 native_funcs_compiled=0"),
        "{diagnostics}"
    );

    let result = jit_command()
        .args([
            "-d",
            "max_execution_time=1",
            "-d",
            "hard_timeout=1",
            "-r",
            &format!("{code} $spin(5000, 123); echo $spin(5000000000, 123);"),
        ])
        .output()
        .expect("run a timed native loop function");
    assert_eq!(result.status.code(), Some(255), "{result:?}");
    let diagnostics = String::from_utf8([result.stdout, result.stderr].concat()).unwrap();
    assert!(diagnostics.contains("Maximum execution time of 1 second exceeded"));
    assert!(
        diagnostics.contains("native_func_entries=1 native_funcs_compiled=1"),
        "{diagnostics}"
    );
}

#[test]
fn empty_code_is_valid() {
    check(run(&["-n", "-r", ""]), "", "", 0);
}

#[test]
fn argv_is_standard_input_code_then_trailing_arguments() {
    check(
        run(&["-n", "-r", "var_dump($argc, $argv);", "a", "b"]),
        "int(3)\n\
         array(3) {\n  \
           [0]=>\n  \
           string(19) \"Standard input code\"\n  \
           [1]=>\n  \
           string(1) \"a\"\n  \
           [2]=>\n  \
           string(1) \"b\"\n\
         }\n",
        "",
        0,
    );
}

#[test]
fn magic_constants_are_getcwd_and_command_line_code() {
    let d = scratch("magic");
    let dir = d.to_str().unwrap();
    check(
        run_in(Some(&d), &["-n", "-r", "var_dump(__FILE__, __DIR__);"]),
        &format!(
            "string(17) \"Command line code\"\nstring({}) \"{dir}\"\n",
            dir.len()
        ),
        "",
        0,
    );
}

#[test]
fn server_variables_report_standard_input_code() {
    let code = r#"var_dump($_SERVER["PHP_SELF"], $_SERVER["SCRIPT_NAME"],
        $_SERVER["SCRIPT_FILENAME"], $_SERVER["PATH_TRANSLATED"], $_SERVER["argv"]);"#;
    check(
        run(&["-n", "-r", code]),
        "string(19) \"Standard input code\"\n\
         string(19) \"Standard input code\"\n\
         string(0) \"\"\n\
         string(0) \"\"\n\
         array(1) {\n  \
           [0]=>\n  \
           string(19) \"Standard input code\"\n\
         }\n",
        "",
        0,
    );
}

#[test]
fn no_included_files_and_no_backtrace() {
    check(
        run(&[
            "-n",
            "-r",
            "var_dump(get_included_files(), debug_backtrace());",
        ]),
        "array(0) {\n}\narray(0) {\n}\n",
        "",
        0,
    );
}

#[test]
fn closing_tag_resumes_inline_html() {
    check(
        run(&["-n", "-r", "echo 1; ?>hi<?php echo 2;"]),
        "1hi2",
        "",
        0,
    );
}

#[test]
fn leading_open_tag_is_a_syntax_error() {
    // The scanner starts after an implicit open tag, so `<?php` is an error.
    // The reference adds ", expecting end of file" for the `<` token; php-rs's
    // parser drops the expectation for every unexpected token, files included.
    let (out, err, code) = run(&["-n", "-r", "<?php echo 2;"]);
    assert_eq!(err, "");
    assert!(out.starts_with("\nParse error: syntax error, unexpected token \"<\""));
    assert!(
        out.ends_with(" in Command line code on line 1\n"),
        "{out:?}"
    );
    assert_eq!(code, 255);
}

#[test]
fn parse_error_exits_255() {
    check(
        run(&["-n", "-r", "echo"]),
        "\nParse error: syntax error, unexpected end of file in Command line code on line 1\n",
        "",
        255,
    );
}

#[test]
fn uncaught_exception_exits_255() {
    check(
        run(&["-n", "-r", "throw new Exception(\"x\");"]),
        "\nFatal error: Uncaught Exception: x in Command line code:1\n\
         Stack trace:\n\
         #0 {main}\n  \
           thrown in Command line code on line 1\n",
        "",
        255,
    );
}

#[test]
fn undefined_function_is_a_fatal_error() {
    check(
        run(&["-n", "-r", "undefined_fn();"]),
        "\nFatal error: Uncaught Error: Call to undefined function undefined_fn() \
         in Command line code:1\n\
         Stack trace:\n\
         #0 {main}\n  \
           thrown in Command line code on line 1\n",
        "",
        255,
    );
}

#[test]
fn warning_keeps_exit_zero() {
    check(
        run(&["-n", "-r", "echo $undef;"]),
        "\nWarning: Undefined variable $undef in Command line code on line 1\n",
        "",
        0,
    );
}

#[test]
fn exit_status_is_the_argument() {
    check(run(&["-n", "-r", "exit(3);"]), "", "", 3);
}

#[test]
fn die_prints_its_message_and_exits_zero() {
    check(run(&["-n", "-r", "die(\"bye\");"]), "bye", "", 0);
}

#[test]
fn double_dash_ends_option_parsing() {
    check(
        run(&["-n", "-r", "var_dump($argv);", "--", "-x", "a"]),
        "array(3) {\n  \
           [0]=>\n  \
           string(19) \"Standard input code\"\n  \
           [1]=>\n  \
           string(2) \"-x\"\n  \
           [2]=>\n  \
           string(1) \"a\"\n\
         }\n",
        "",
        0,
    );
}

#[test]
fn hide_args_runs_nothing() {
    check(run(&["-n", "-r", "echo 1;", "-H"]), "", "", 0);
    check(run(&["-n", "-H", "-r", "echo 1;"]), "", "", 0);
}

#[test]
fn dash_d_applies_before_and_after_the_code() {
    for args in [
        ["-n", "-d", "error_reporting=0", "-r", "echo $undef;"],
        ["-n", "-r", "echo $undef;", "-d", "error_reporting=0"],
    ] {
        check(run(&args), "", "", 0);
    }
    check(
        run(&[
            "-n",
            "-nd",
            "max_execution_time=111",
            "-r",
            "var_dump(ini_get(\"max_execution_time\"));",
        ]),
        "string(3) \"111\"\n",
        "",
        0,
    );
}

#[test]
fn attached_and_bundled_option_forms() {
    check(run(&["-n", "-recho 1;"]), "1", "", 0);
    check(run(&["-n", "-nr", "echo 1;"]), "1", "", 0);
}

#[test]
fn stdin_is_ignored() {
    let mut child = Command::new(BIN)
        .args(["-n", "-r", "echo 'CODE';"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"<?php echo 'STDIN';")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "CODE");
    assert_eq!(String::from_utf8(out.stderr).unwrap(), "");
    assert!(out.status.success());
}

#[test]
fn lint_after_direct_code_is_ignored() {
    check(run(&["-n", "-r", "echo 1;", "-l"]), "1", "", 0);
}

#[test]
fn mode_conflicts_are_reported_on_stdout() {
    for (args, msg) in [
        (&["-n", "-r", "echo 1;", "-f", "x.php"][..], CONFLICT),
        (&["-n", "-l", "-r", "echo 1;"], CONFLICT),
        (&["-n", "-r", "echo 1;", "-a"], CONFLICT),
        (&["-n", "-r", "echo 1;", "-B", "b"], CONFLICT),
        (&["-n", "-r", "echo 1;", "-R", "c"], CONFLICT),
        (&["-n", "-r", "echo 1;", "-E", "e"], CONFLICT),
        (&["-n", "-r", "echo 1;", "-F", "x.php"], CONFLICT),
        (
            &["-n", "-r", "echo 1;", "-r", "echo 2;"],
            "You can use -r only once.\n",
        ),
        (
            &["-n", "-r", "echo 1;", "-s"],
            "Source highlighting only works for files.\n",
        ),
        // Before -r, -s and -w only switch the mode, so -r sees a conflict
        (&["-n", "-s", "-r", "echo 1;"], CONFLICT),
        (&["-n", "-w", "-r", "echo 1;"], CONFLICT),
        (
            &["-n", "-r", "echo 1;", "-w"],
            "Source stripping only works for files.\n",
        ),
    ] {
        check(run(args), msg, "", 1);
    }
}

#[test]
fn missing_argument_is_reported_by_clap() {
    // clap owns the option scan now, so its own message and exit code 2
    // replace `Error in argument 1, char 2: ...` plus usage and exit 1.
    check(
        run(&["-r"]),
        "",
        "error: a value is required for '-r <code>' but none was supplied\n\
         \n\
         For more information, try '--help'.\n",
        2,
    );
}

#[test]
fn unknown_option_is_reported_by_clap() {
    check(
        run(&["-n", "-z"]),
        "",
        "error: unexpected argument '-z' found\n\
         \n  \
           tip: to pass '-z' as a value, use '-- -z'\n\
         \n\
         Usage: php-rs [OPTIONS] [args]...\n\
         \n\
         For more information, try '--help'.\n",
        2,
    );
    // A `-:` flag is no longer php's special ": in flags" case either.
    check(
        run(&["-n", "-n:"]),
        "",
        "error: unexpected argument '-:' found\n\
         \n  \
           tip: to pass '-:' as a value, use '-- -:'\n\
         \n\
         Usage: php-rs [OPTIONS] [args]...\n\
         \n\
         For more information, try '--help'.\n",
        2,
    );
}

#[test]
fn help_prints_claps_usage_and_exits_zero() {
    // The reference's php_cli_usage() text is gone: clap's --help lists every
    // option php-rs accepts, php-rs's own long flags included.
    let (out, err, code) = run(&["-h"]);
    assert_eq!(err, "");
    assert_eq!(code, 0);
    assert!(
        out.starts_with("A PHP 8.5 interpreter\n\nUsage: php-rs"),
        "{out}"
    );
    for opt in ["-r <code>", "-a", "--run <file>", "--parse-all"] {
        assert!(out.contains(opt), "help omits {opt}: {out}");
    }
    check(run(&["-n", "-r", "echo 1;", "-h"]), &run(&["-h"]).0, "", 0);
}

#[test]
fn script_file_names_the_program_but_never_runs() {
    let d = scratch("scriptfile");
    std::fs::write(d.join("x.php"), "<?php echo \"FILE\";").unwrap();
    check(
        run_in(
            Some(&d),
            &[
                "-n",
                "-f",
                "x.php",
                "-r",
                "var_dump($argv[0], __FILE__, $_SERVER[\"SCRIPT_FILENAME\"]);",
            ],
        ),
        "string(5) \"x.php\"\n\
         string(17) \"Command line code\"\n\
         string(5) \"x.php\"\n",
        "",
        0,
    );
}

#[test]
fn missing_script_file_is_an_error() {
    check(
        run(&["-n", "-f", "nope.php", "-r", "echo 1;"]),
        "",
        "Could not open input file: nope.php\n",
        1,
    );
}

#[test]
fn include_resolves_against_the_working_directory() {
    let d = scratch("include");
    std::fs::write(d.join("inc.php"), "<?php echo \"INC:\", __FILE__;").unwrap();
    let dir = d.to_str().unwrap();
    check(
        run_in(Some(&d), &["-n", "-r", "include \"inc.php\";"]),
        &format!("INC:{dir}/inc.php"),
        "",
        0,
    );
}
