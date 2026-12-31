#[cfg(feature = "ext-readline")]
#[test]
fn surface() {
    #[cfg(target_os = "linux")]
    let expected = r#"string(8) "readline"
bool(true)
string(3) "8.2"
string(5) "other"
array(13) {
  [0]=>
  string(8) "readline"
  [1]=>
  string(13) "readline_info"
  [2]=>
  string(20) "readline_add_history"
  [3]=>
  string(22) "readline_clear_history"
  [4]=>
  string(21) "readline_list_history"
  [5]=>
  string(21) "readline_read_history"
  [6]=>
  string(22) "readline_write_history"
  [7]=>
  string(28) "readline_completion_function"
  [8]=>
  string(33) "readline_callback_handler_install"
  [9]=>
  string(27) "readline_callback_read_char"
  [10]=>
  string(32) "readline_callback_handler_remove"
  [11]=>
  string(18) "readline_redisplay"
  [12]=>
  string(20) "readline_on_new_line"
}
bool(true)
one
two
lines
bool(true)
bool(true)
bool(true)
NULL
NULL
"#;
    #[cfg(not(target_os = "linux"))]
    let expected = r#"string(7) "libedit"
bool(true)
string(16) "EditLine wrapper"
string(0) ""
array(12) {
  [0]=>
  string(8) "readline"
  [1]=>
  string(13) "readline_info"
  [2]=>
  string(20) "readline_add_history"
  [3]=>
  string(22) "readline_clear_history"
  [4]=>
  string(21) "readline_read_history"
  [5]=>
  string(22) "readline_write_history"
  [6]=>
  string(28) "readline_completion_function"
  [7]=>
  string(33) "readline_callback_handler_install"
  [8]=>
  string(27) "readline_callback_read_char"
  [9]=>
  string(32) "readline_callback_handler_remove"
  [10]=>
  string(18) "readline_redisplay"
  [11]=>
  string(20) "readline_on_new_line"
}
bool(true)
_HiStOrY_V2_
one
two\012lines
bool(true)
bool(true)
bool(true)
NULL
NULL
"#;
    super::Case::new(
        "readline/surface.php",
        r#"<?php
// requires: readline
// Check the platform history codec and the info/completion/callback entry points.
var_dump(READLINE_LIB, defined('READLINE_LIB'));
var_dump(readline_info('library_version'), readline_info('readline_name'));
var_dump(get_extension_funcs('readline'));
readline_add_history('one');
readline_add_history("two\nlines");
$f = tempnam(sys_get_temp_dir(), 'rl');
var_dump(readline_write_history($f));
echo file_get_contents($f);
var_dump(readline_clear_history());
var_dump(readline_read_history($f));
unlink($f);
$cb = function ($line, $pos) { return ['foo']; };
var_dump(readline_completion_function($cb));
var_dump(readline_redisplay(), readline_on_new_line());
"#,
    )
    .check(expected.as_bytes(), 0);
}

#[cfg(feature = "ext-readline")]
#[test]
fn history() {
    #[cfg(not(target_os = "linux"))]
    let expected: &[u8] = r#"bool(true)
_HiStOrY_V2_
a\040b
a\040b

a
a\134b\011c\012d\^Me
\^A\^_\^?
\M^@\M^_
\M^@
café\040中文
bool(true)
bool(true)
_HiStOrY_V2_
first
a\040b
a\040b

a
a\134b\011c\012d\^Me
\^A\^_\^?
\M^@\M^_
\M^@
café\040中文
bool(false)
bool(true)
bool(true)
_HiStOrY_V2_
last\040line
string(0) ""
string(1) "a"
int(3)
string(0) ""
string(3) "one"
int(0)
int(42)
"#
    .as_bytes();
    #[cfg(target_os = "linux")]
    let expected: &[u8] = b"bool(true)\n\
a b\n\
a b\n\
\n\
a\n\
a\\b\tc\n\
d\r\
e\n\
\x01\x1f\x7f\n\
\x80\x9f\n\
\xc2\x80\n\
caf\xc3\xa9 \xe4\xb8\xad\xe6\x96\x87\n\
bool(true)\n\
bool(true)\n\
first\n\
a b\n\
a b\n\
a\n\
a\\b\tc\n\
d\r\
e\n\
\x01\x1f\x7f\n\
\x80\x9f\n\
\xc2\x80\n\
caf\xc3\xa9 \xe4\xb8\xad\xe6\x96\x87\n\
bool(true)\n\
bool(true)\n\
bool(true)\n\
_HiStOrY_V2_\n\
string(0) \"\"\n\
string(1) \"a\"\n\
int(3)\n\
string(5) \"other\"\n\
string(3) \"one\"\n\
int(0)\n\
int(42)\n";
    super::Case::new(
        "readline/history.php",
        r#"<?php
// requires: readline
// Exercise raw history bytes and embedded newlines on both backends.
$f = tempnam(sys_get_temp_dir(), 'rl');
try {
    readline_clear_history();
    foreach (["a b", "a b", "", "a\0b", "a\\b\tc\nd\re", "\x01\x1f\x7f", "\x80\x9f", "\xc2\x80", "café 中文"] as $line) {
        readline_add_history($line);
    }
    var_dump(readline_write_history($f));
    echo file_get_contents($f);
    readline_clear_history();
    readline_add_history("first");
    var_dump(readline_read_history($f), readline_write_history($f));
    echo file_get_contents($f);
    file_put_contents($f, "plain text\n");
    var_dump(readline_read_history($f));
    file_put_contents($f, "_HiStOrY_V2_\nlast\\040line");
    readline_clear_history();
    var_dump(readline_read_history($f), readline_write_history($f));
    echo file_get_contents($f);
    var_dump(readline_info("LINE_BUFFER", "a\0b"), readline_info("line_buffer"), readline_info("end"));
    var_dump(readline_info("readline_name", "one"), readline_info("readline_name", "two"));
    var_dump(readline_info("attempted_completion_over", 42), readline_info("attempted_completion_over"));
} finally {
    unlink($f);
}
"#,
    )
    .check(expected,0);
}

#[cfg(all(target_os = "linux", feature = "ext-readline"))]
#[test]
fn gnu_state() {
    super::Case::new(
        "readline/gnu-state.php",
        r#"<?php
var_dump(array_keys(readline_info()));
foreach (['pending_input', 'completion_append_character'] as $key) {
    foreach (["\xfftail", "\0", "a"] as $value) {
        $previous = readline_info($key, $value);
        $current = readline_info(strtoupper($key));
        var_dump(is_string($previous) ? bin2hex($previous) : $previous,
                 is_string($current) ? bin2hex($current) : $current,
                 $current === readline_info()[$key]);
    }
}
var_dump(readline_info('pending_input', ''), readline_info('done', 12), readline_info('done'));
var_dump(readline_info('completion_suppress_append', 1), readline_info('completion_suppress_append'));
var_dump(readline('Prompt:'), readline_info('prompt'), readline_info('done'));
"#,
    )
    .with_script()
    .check(
        br#"array(14) {
  [0]=>
  string(11) "line_buffer"
  [1]=>
  string(5) "point"
  [2]=>
  string(3) "end"
  [3]=>
  string(4) "mark"
  [4]=>
  string(4) "done"
  [5]=>
  string(13) "pending_input"
  [6]=>
  string(6) "prompt"
  [7]=>
  string(13) "terminal_name"
  [8]=>
  string(27) "completion_append_character"
  [9]=>
  string(26) "completion_suppress_append"
  [10]=>
  string(16) "erase_empty_line"
  [11]=>
  string(15) "library_version"
  [12]=>
  string(13) "readline_name"
  [13]=>
  string(25) "attempted_completion_over"
}
int(0)
int(255)
bool(true)
int(255)
int(0)
bool(true)
int(0)
int(97)
bool(true)
string(2) "20"
string(2) "ff"
bool(true)
string(2) "ff"
string(0) ""
bool(true)
string(0) ""
string(2) "61"
bool(true)
int(97)
int(0)
int(12)
bool(false)
bool(true)
Prompt:bool(false)
string(7) "Prompt:"
int(1)
"#,
        0,
    );
}

#[cfg(all(target_os = "linux", feature = "ext-readline"))]
#[test]
fn gnu_history() {
    super::Case::new(
        "readline/gnu-history.php",
        r##"<?php
$file = tempnam(sys_get_temp_dir(), 'rl');
try {
    file_put_contents($file, "#1234\none\r\n\n#5678\ntwo\0x\nunterminated");
    readline_add_history("existing");
    var_dump(readline_read_history($file), readline_list_history());
    readline_clear_history();
    file_put_contents($file, "");
    var_dump(readline_read_history($file), readline_list_history());
    file_put_contents($file, "first\n#123\n");
    var_dump(readline_read_history($file), readline_list_history());
} finally {
    unlink($file);
}
"##,
    )
    .with_script()
    .check(
        br##"bool(true)
array(3) {
  [0]=>
  string(8) "existing"
  [1]=>
  string(3) "one"
  [2]=>
  string(3) "two"
}
bool(true)
array(0) {
}
bool(true)
array(2) {
  [0]=>
  string(5) "first"
  [1]=>
  string(4) "#123"
}
"##,
        0,
    );
}
