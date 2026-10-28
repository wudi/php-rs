<?php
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
