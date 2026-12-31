#[test]
fn backtrace_include_pseudo_frame() {
    super::Case::new(
        "exceptions/backtrace_include_pseudo_frame.php",
        r#"<?php
// A failed include() raises its warning before the included frame exists, so
// debug_backtrace inside the error handler still sees the caller sitting on
// the include op: PHP repeats that frame as an `include()` pseudo frame.
function handler($no, $str, $file, $line) {
    foreach (debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS) as $i => $frame) {
        echo $i, ": ", $frame['function'] ?? '(none)', "\n";
    }
    return true;
}
set_error_handler('handler');
include 'no_such_file_for_backtrace.php';
"#,
    )
    .check(b"0: handler\n1: include\n0: handler\n1: include\n", 0);
}

#[test]
fn errorexception_defaults() {
    super::Case::new("exceptions/errorexception_defaults.php", r#"<?php
// PHP: when `$filename` is given but `$line` is null, the line is reset to 0.
$e = new ErrorException("m", 0, E_ERROR, "abc.php");
var_dump($e->getFile(), $e->getLine(), $e->getSeverity());
$e = new ErrorException("m", 0, E_ERROR, "abc.php", 123);
var_dump($e->getFile(), $e->getLine());
$e = new ErrorException("m", 0, E_WARNING);
var_dump($e->getFile() === __FILE__, $e->getLine(), $e->getSeverity());
"#)
        .with_script()
        .check(b"string(7) \"abc.php\"\nint(0)\nint(1)\nstring(7) \"abc.php\"\nint(123)\nbool(true)\nint(7)\nint(2)\n", 0);
}

#[test]
fn html_errors_docref() {
    super::Case::new("exceptions/html_errors_docref.php", r#"<?php
// html_errors formats error messages for the browser: the docref link only
// appears when docref_root is set, its visible text carries docref_ext, and
// the message itself is escaped with ENT_COMPAT (single quotes survive).
ini_set('html_errors', '1');
ini_set('docref_root', '/');
ini_set('docref_ext', '.html');
// fixed, so the message does not carry the build's compiled-in default path
ini_set('include_path', '.');
error_reporting(E_ALL);
include 'no_such_file_html.php';
echo "after\n";
"#)
        .check(r#"<br />
<b>Warning</b>:  include(no_such_file_html.php) [<a href='/function.include.html'>function.include.html</a>]: Failed to open stream: No such file or directory in <b>Standard input code</b> on line <b>11</b><br />
<br />
<b>Warning</b>:  include() [<a href='/function.include.html'>function.include.html</a>]: Failed opening 'no_such_file_html.php' for inclusion (include_path='.') in <b>Standard input code</b> on line <b>11</b><br />
after
"#.as_bytes(), 0);
}
