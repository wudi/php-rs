<?php

ini_set('memory_limit', '16M');
$text = str_repeat('x', 10 * 1024 * 1024);
$text[0] = 'a';
$text[-1] = 'z';
var_dump(strlen($text), $text[0], $text[-1]);
unset($text);

$text = str_repeat('x', 16);
$copy = $text;
$ref =& $text;
$ref[0] = 'a';
$text[-1] = 'z';
var_dump($text, $ref, $copy);
