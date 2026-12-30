//! `php -a`: the interactive shell, byte-for-byte against `/opt/homebrew/bin/php -n`.
//!
//! Most tests pipe stdin. The terminal case uses a pseudo-terminal to exercise
//! prompts and editing. Each expected string was measured from the reference with
//! `-n`, so the tests need no reference binary; each run gets its own `$HOME`
//! so the shell's `~/.php_history` never touches the real one.

#![cfg(feature = "ext-readline")]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_php-rs");

/// A scratch directory unique to this process and test.
fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("php-rs-repl-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Run with `HOME` pointed at the scratch directory and no `PHP_HISTFILE`.
fn run_in(dir: &Path, args: &[&str], stdin: &[u8]) -> (String, String, i32) {
    let out = Command::new(BIN)
        .args(args)
        .env("HOME", dir)
        .env_remove("PHP_HISTFILE")
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            c.stdin.as_mut().unwrap().write_all(stdin)?;
            c.wait_with_output()
        })
        .expect("failed to run php-rs");
    (
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
        out.status.code().unwrap_or(-1),
    )
}

/// The shell with `-n -a` and the given snippet stream.
fn shell(name: &str, stdin: &[u8]) -> (String, String, i32) {
    run_in(&scratch(name), &["-n", "-a"], stdin)
}

#[track_caller]
fn check(got: (String, String, i32), out: &str, err: &str, code: i32) {
    assert_eq!(got.0, out, "stdout");
    assert_eq!(got.1, err, "stderr");
    assert_eq!(got.2, code, "exit code");
}

const BANNER: &str = "Interactive shell\n\n";

#[test]
fn end_of_input_prints_only_the_banner() {
    check(shell("eof", b""), BANNER, "", 0);
}

#[test]
fn a_missing_terminfo_entry_warns_like_the_reference() {
    // `TERM=VT100` fails libedit's termcap lookup, so the library itself
    // prints this on stderr; the bytes are the ones the reference emits.
    let d = scratch("termcap");
    let out = Command::new(BIN)
        .args(["-n", "-a"])
        .env("TERM", "VT100")
        .env("HOME", &d)
        .env_remove("PHP_HISTFILE")
        .current_dir(&d)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .and_then(|c| c.wait_with_output())
        .expect("failed to run php-rs");
    assert_eq!(String::from_utf8(out.stdout).unwrap(), BANNER);
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "No entry for terminal type \"VT100\";\nusing dumb terminal settings.\n"
    );
    assert!(out.status.success());
}

#[test]
fn a_statement_runs_when_the_snippet_is_valid() {
    check(
        shell("one", b"echo 1;\n"),
        "Interactive shell\n\n1\n",
        "",
        0,
    );
    check(
        shell("two", b"echo 1;\necho 2;\n"),
        "Interactive shell\n\n1\n2\n",
        "",
        0,
    );
}

#[test]
fn a_snippet_without_a_semicolon_is_never_evaluated() {
    // `cli_is_valid_code` keeps asking for more input, then EOF drops it.
    check(shell("nosemi", b"echo 1\n"), BANNER, "", 0);
}

#[test]
fn continuation_prompt_collects_a_function_body() {
    check(
        shell(
            "func",
            b"function f($x) {\n  return $x * 2;\n}\necho f(21);\n",
        ),
        "Interactive shell\n\n42\n",
        "",
        0,
    );
}

#[test]
fn heredoc_and_nowdoc_span_lines() {
    check(
        shell(
            "heredoc",
            b"$a = <<<EOT\nhi\nEOT;\n$b = <<<'EOT'\n$x\nEOT;\necho $a, $b;\n",
        ),
        "Interactive shell\n\nhi$x\n",
        "",
        0,
    );
}

#[test]
fn exit_and_quit_lines_leave_the_shell() {
    check(
        shell("exit", b"echo 1;\nexit\n"),
        "Interactive shell\n\n1\n",
        "",
        0,
    );
    check(
        shell("quit", b"echo 1;\nquit\n"),
        "Interactive shell\n\n1\n",
        "",
        0,
    );
}

#[test]
fn exit_sets_the_status_and_die_still_prints() {
    check(shell("exit3", b"exit(3);\n"), BANNER, "", 3);
    check(
        shell("die", b"die('bye');\n"),
        "Interactive shell\n\nbye\n",
        "",
        0,
    );
}

#[test]
fn blank_and_comment_lines_produce_nothing() {
    check(
        shell("blank", b"\n\n// hi\n# there\n/* x */\necho 'b';\n"),
        "Interactive shell\n\nb\n",
        "",
        0,
    );
}

#[test]
fn a_parse_error_is_reported_and_the_shell_continues() {
    check(
        shell("parse", b"echo ;\necho 2;\n"),
        "Interactive shell\n\n\nParse error: syntax error, unexpected token \";\" \
         in php shell code on line 1\n2\n",
        "",
        255,
    );
}

#[test]
fn an_uncaught_exception_is_a_warning_and_the_shell_continues() {
    check(
        shell("uncaught", b"throw new Exception('boom');\necho 2;\n"),
        "Interactive shell\n\n\nWarning: Uncaught Exception: boom in php shell code:1\n\
         Stack trace:\n\
         #0 {main}\n  \
           thrown in php shell code on line 1\n2\n",
        "",
        0,
    );
}

#[test]
fn an_undefined_variable_warns_like_any_other_snippet() {
    // The shell scope is PHP's global symbol table, not a reference: an
    // undefined CV still reports itself (`attach_symbol_table`).
    check(
        shell("undef", b"echo $nope;\n"),
        "Interactive shell\n\n\nWarning: Undefined variable $nope in php shell code on line 1\n",
        "",
        0,
    );
}

#[test]
fn unset_inside_one_snippet_drops_the_variable() {
    check(
        shell("unset", b"$a = 1; unset($a); var_dump(isset($a));\n"),
        "Interactive shell\n\nbool(false)\n",
        "",
        0,
    );
}

#[test]
fn globals_aliases_a_snippet_variable() {
    check(
        shell("globals", b"$GLOBALS['h'] = 1; echo $h;\n"),
        "Interactive shell\n\n1\n",
        "",
        0,
    );
}

#[test]
fn readline_info_reports_the_line_and_library() {
    check(
        shell(
            "info",
            b"var_dump(READLINE_LIB, readline_info('library_version'));\n",
        ),
        "Interactive shell\n\n\
         string(7) \"libedit\"\n\
         string(16) \"EditLine wrapper\"\n",
        "",
        0,
    );
    // The no-argument form snapshots the variable state; line_buffer keeps the
    // line and its terminator, point and end stay where libedit reset them.
    check(
        shell("info-all", b"var_dump(readline_info());\n"),
        "Interactive shell\n\n\
         array(6) {\n  \
           [\"line_buffer\"]=>\n  \
           string(27) \"var_dump(readline_info());\n\"\n  \
           [\"point\"]=>\n  \
           int(0)\n  \
           [\"end\"]=>\n  \
           int(0)\n  \
           [\"library_version\"]=>\n  \
           string(16) \"EditLine wrapper\"\n  \
           [\"readline_name\"]=>\n  \
           string(0) \"\"\n  \
           [\"attempted_completion_over\"]=>\n  \
           int(0)\n\
         }\n",
        "",
        0,
    );
}

#[test]
fn history_is_written_in_the_libedit_codec() {
    let d = scratch("history");
    let hist = d.join("hist");
    let mut cmd = Command::new(BIN);
    let out = cmd
        .args(["-n", "-a"])
        .env("HOME", &d)
        .env("PHP_HISTFILE", &hist)
        .current_dir(&d)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            c.stdin.as_mut().unwrap().write_all(b"echo 1;\necho 2;\n")?;
            c.wait_with_output()
        })
        .unwrap();
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "Interactive shell\n\n1\n2\n"
    );
    assert!(out.status.success());
    assert_eq!(
        std::fs::read(&hist).unwrap(),
        b"_HiStOrY_V2_\necho\\0401;\necho\\0402;\n"
    );
}

#[test]
fn a_hash_line_sets_an_ini_entry() {
    // `#name=value` is the shell's ini line (readline_cli.c), not a comment.
    check(
        shell("ini", b"#error_reporting=0\necho $nope;\n"),
        BANNER,
        "",
        0,
    );
}

#[test]
fn dash_d_applies_to_the_snippets() {
    let d = scratch("dash-d");
    check(
        run_in(
            &d,
            &["-n", "-d", "error_reporting=0", "-a"],
            b"echo $nope;\n",
        ),
        BANNER,
        "",
        0,
    );
}

#[test]
fn a_trailing_line_without_newline_still_runs() {
    check(
        shell("nonewline", b"echo 1;"),
        "Interactive shell\n\n1\n",
        "",
        0,
    );
    // libedit also ends a line at "\r".
    check(
        shell("cr", b"echo 1;\recho 2;\r"),
        "Interactive shell\n\n1\n2\n",
        "",
        0,
    );
}

#[test]
fn a_script_argument_only_fills_the_superglobals() {
    let d = scratch("script");
    std::fs::write(d.join("x.php"), "<?php echo 'FILE';").unwrap();
    check(
        run_in(
            &d,
            &["-n", "-a", "x.php", "a", "b"],
            b"var_dump($argv, $argc, $_SERVER['PHP_SELF']);\n",
        ),
        "Interactive shell\n\n\
         array(3) {\n  \
           [0]=>\n  \
           string(5) \"x.php\"\n  \
           [1]=>\n  \
           string(1) \"a\"\n  \
           [2]=>\n  \
           string(1) \"b\"\n\
         }\n\
         int(3)\n\
         string(5) \"x.php\"\n",
        "",
        0,
    );
}

#[test]
fn a_missing_script_argument_is_an_error() {
    let d = scratch("missing");
    check(
        run_in(&d, &["-n", "-a", "nope.php"], b""),
        BANNER,
        "Could not open input file: nope.php\n",
        1,
    );
}

#[test]
fn the_pager_receives_the_snippet_output_too() {
    // `cli_shell_write` sends bytes to `popen(cli.pager, "w")` as well.
    check(
        shell("pager-cat", b"#cli.pager=cat\necho 'pg';\n"),
        "Interactive shell\n\npgpg",
        "",
        0,
    );
    check(
        shell("pager-missing", b"#cli.pager=nonexistent-pager\necho 1;\n"),
        "Interactive shell\n\n1",
        "sh: nonexistent-pager: command not found\n",
        0,
    );
}

#[test]
fn interactive_conflicts_with_direct_code() {
    let d = scratch("conflict");
    check(
        run_in(&d, &["-n", "-a", "-r", "echo 1;"], b""),
        "Either execute direct code, process stdin or use a file.\n",
        "",
        1,
    );
    // -f after -a is not a conflict: the file only names the program
    std::fs::write(d.join("x.php"), "<?php echo 'FILE';").unwrap();
    check(
        run_in(&d, &["-n", "-a", "-f", "x.php", "a"], b"var_dump($argv);\n"),
        "Interactive shell\n\n\
         array(2) {\n  \
           [0]=>\n  \
           string(5) \"x.php\"\n  \
           [1]=>\n  \
           string(1) \"a\"\n\
         }\n",
        "",
        0,
    );
}

#[test]
fn pipe_readline_preserves_the_terminator_in_the_info_buffer() {
    let code = r#"for ($i=0; $i<4; $i++) echo json_encode([readline("prompt"), readline_info("line_buffer")]), "\n";"#;
    check(
        run_in(&scratch("line-buffer"), &["-n", "-r", code], b"a\r\nlast"),
        r#"["a\r","a\r"]
["","\n"]
["last","last"]
[false,"last"]
"#,
        "",
        0,
    );
}

#[test]
fn pipe_callback_switches_to_full_lines_and_can_remove_itself() {
    let code = r#"
        readline_callback_handler_install('x', function ($line) {
            echo 'cb=', json_encode($line), "\n";
            if ($line === null) var_dump(readline_callback_handler_remove());
        });
        for ($i = 0; $i < 7; $i++) {
            readline_callback_read_char();
            echo json_encode(readline_info('line_buffer')), "\n";
        }
        var_dump(readline_callback_handler_remove());
    "#;
    check(
        run_in(
            &scratch("callback"),
            &["-n", "-r", code],
            "aé\nxyz\n".as_bytes(),
        ),
        r#""a"
"\u00e9"
cb=""
"\n"
cb="xyz"
"xyz\n"
cb=null
bool(true)
"xyz\n"
"xyz\n"
"xyz\n"
bool(false)
"#,
        "",
        0,
    );
}

#[cfg(unix)]
#[test]
fn terminal_edits_history_and_completion_share_the_same_line() {
    use std::fs::File;
    use std::io::Read;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::ptr::null_mut;

    // Wait for each prompt before sending keys so the kernel's canonical
    // line discipline cannot process the keystrokes before the editor starts.
    fn expect(pty: &mut File, expected: &[u8]) {
        let mut got = vec![0; expected.len()];
        let mut count = 0;
        while count < expected.len() {
            let mut poll = libc::pollfd {
                fd: pty.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: poll points to one initialized descriptor.
            assert_eq!(unsafe { libc::poll(&mut poll, 1, 5000) }, 1, "{got:?}");
            let n = pty.read(&mut got[count..]).unwrap();
            assert!(n > 0, "{got:?}");
            count += n;
        }
        assert_eq!(got, expected);
    }

    let dir = scratch("terminal");
    let (mut master, mut slave) = (-1, -1);
    // SAFETY: openpty initializes both fds on success. The files below
    // take ownership exactly once, and the remaining arguments are optional.
    let (mut pty, tty) = unsafe {
        assert_eq!(
            libc::openpty(&mut master, &mut slave, null_mut(), null_mut(), null_mut()),
            0
        );
        assert_eq!(libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC), 0);
        assert_eq!(libc::fcntl(slave, libc::F_SETFD, libc::FD_CLOEXEC), 0);
        (File::from_raw_fd(master), File::from_raw_fd(slave))
    };
    let mut child = Command::new(BIN)
        .args(["-n", "-a"])
        .env("HOME", &dir)
        .env_remove("PHP_HISTFILE")
        .env("TERM", "xterm")
        .current_dir(dir)
        .stdin(tty.try_clone().unwrap())
        .stdout(tty)
        .spawn()
        .unwrap();
    expect(&mut pty, b"Interactive shell\r\n\r\nphp > ");
    pty.write_all(b"echo 46;\x1b[D\x7f\r").unwrap();
    expect(&mut pty, b"echo 46;\x08\x08;\x1b[K\x08\r\n4\r\nphp > ");
    pty.write_all(b"\x1b[A\r").unwrap();
    expect(&mut pty, b"echo 4;\r\n4\r\nphp > ");
    pty.write_all(b"echo strtoup\t'abc');\r").unwrap();
    expect(&mut pty, b"echo strtoupper('abc');\r\nABC\r\nphp > ");
    pty.write_all(b"\x04").unwrap();
    expect(&mut pty, b"^D");
    assert!(child.wait().unwrap().success());
}

#[test]
fn malformed_multibyte_input_preserves_the_next_read_boundary() {
    let code = r#"for ($i=0; $i<3; $i++) echo json_encode(readline()), "\n";"#;
    let expected = if cfg!(target_os = "macos") {
        "\"a\"\n\"56789\"\n\"next\"\n"
    } else {
        "\"a0123456789\"\n\"next\"\nfalse\n"
    };
    check(
        run_in(
            &scratch("malformed"),
            &["-n", "-r", code],
            b"a\xc20123456789\nnext\n",
        ),
        expected,
        "",
        0,
    );
}
