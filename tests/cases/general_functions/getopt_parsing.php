<?php
// getopt() reads the process argv (main/getopt.c); a differential case runs
// with no extra arguments, so only the empty result and $rest_index are
// observable here -- the option forms are covered by php-src's getopt*.phpt.
$rest = 0;
var_dump(getopt('a:v', array('long:')));
var_dump($rest);
$argv = array('t.php', '-a', 'x');
var_dump(getopt('a:'));
$argv = null;
var_dump(getopt('a:'));
