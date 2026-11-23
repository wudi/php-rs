<?php
// `=== null` / `!== null` on the literal fast path: references, undef and
// objects still compare by the dereferenced value.
$a = null;
$r = &$a;
var_dump($r === null, $r !== null, $a === null);
$r = 1;
var_dump($r === null, $a === null, $a !== null);
$arr = [null];
var_dump($arr[0] === null, $arr[1] === null);
$o = new stdClass;
var_dump($o === null, null === $o, null === $a, null !== $a);
unset($a);
var_dump($a === null, $a !== null, null === $a);
