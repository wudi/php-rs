<?php
// more arguments than an 8-bit SEND slot held: every parameter, including
// the 300th by-ref one, must still bind
$params = implode(',', array_map(fn($i) => "\$a$i", range(1, 299))) . ', &$last';
eval("function f($params) { \$last = 'changed'; }");
$args = array_fill(0, 299, 'x');
$last = 'orig';
$call = 'f(' . implode(',', array_map(fn($i) => "\$args[$i]", range(0, 298))) . ', $last);';
eval($call);
var_dump($last, $args[298]);
