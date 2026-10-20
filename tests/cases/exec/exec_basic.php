<?php
var_dump(exec("echo hi"));
var_dump(exec("printf 'x  \ty  '"));
var_dump(exec("true"));
$c = null;
var_dump(exec("exit 3", $o, $c));
var_dump($c);
var_dump(exec("printf 'no-newline'"));
