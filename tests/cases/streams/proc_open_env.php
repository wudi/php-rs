<?php
// proc_open()'s environment values go through zval_get_string
// (proc_open.c:189): an array value warns and becomes "Array".
$env = ['test' => [1, 2, 3], 'PATH' => getenv('PATH')];
$p = proc_open('true', [1 => ['pipe', 'w']], $pipes, '.', $env);
var_dump(is_resource($p));
if (is_resource($p)) {
    stream_get_contents($pipes[1]);
    var_dump(proc_close($p));
}
var_dump(is_array($env['test']));
