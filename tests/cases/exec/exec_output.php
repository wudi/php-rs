<?php
$o = "scalar";
var_dump(exec("printf 'a\nb\n'", $o));
var_dump($o);
$o2 = [0 => "keep"];
exec("printf 'x\n\ny\n\n'", $o2);
var_dump($o2);
