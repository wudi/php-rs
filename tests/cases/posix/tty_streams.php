<?php
// requires: posix
// tty functions: fds behind streams, manual ZPP warnings and coercions
var_dump(posix_isatty(STDIN), posix_isatty(STDOUT), posix_isatty(STDERR));
var_dump(posix_ttyname(STDIN), posix_ttyname(STDOUT), posix_ttyname(STDERR));
$f = fopen(__FILE__, 'r');
var_dump(posix_isatty($f));
var_dump(posix_ttyname($f));
fclose($f);
error_reporting(E_ALL);
var_dump(posix_isatty(null));
var_dump(posix_isatty(false), posix_isatty(true), posix_isatty(1));
var_dump(posix_isatty(1.0));
var_dump(posix_isatty(5.5));
var_dump(posix_isatty("1"), posix_isatty("1.0"));
var_dump(posix_isatty("5.5"));
var_dump(posix_isatty("Hello"));
var_dump(posix_isatty([]));
var_dump(posix_isatty(new stdClass()));
var_dump(posix_isatty(-1));
var_dump(posix_isatty(10024));
var_dump(posix_isatty(2**50+1));
echo posix_strerror(posix_get_last_error()), "\n";
var_dump(posix_ttyname(null));
var_dump(posix_ttyname(1.0));
var_dump(posix_ttyname(5.5));
var_dump(posix_ttyname("1"));
var_dump(posix_ttyname("5.5"));
var_dump(posix_ttyname("Hello"));
var_dump(posix_ttyname([]));
var_dump(posix_ttyname(new stdClass()));
var_dump(posix_ttyname(-1));
var_dump(posix_ttyname(2**50+1));
echo posix_strerror(posix_get_last_error()), "\n";
// a user-space stream whose stream_cast refuses: the cast warning fires
class NoCast {
    public $context; public $handle;
    public function stream_cast(int $castAs) { return false; }
    public function stream_open($p, $m, $o, &$op) { return true; }
    public function stream_close() {}
}
stream_wrapper_register('nocast', NoCast::class);
$fp = fopen('nocast://x', 'r+');
var_dump(posix_isatty($fp));
var_dump(posix_ttyname($fp));
fclose($fp);
// a non-stream resource type
$ctx = stream_context_create();
var_dump(@posix_isatty($ctx));
var_dump(@posix_ttyname($ctx));
