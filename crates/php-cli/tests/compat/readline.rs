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
// The whole ext/readline surface, off a terminal: libedit's non-tty readline,
// its history codec, and the info/completion/callback entry points.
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
