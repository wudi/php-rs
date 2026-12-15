<?php
// The product name affects alphabetical order. Check the raw CLI list
// against each runtime's registered names, including both section headings.
$modules = get_loaded_extensions();
$engine = get_loaded_extensions(true);
sort($modules, SORT_STRING | SORT_FLAG_CASE);
sort($engine, SORT_STRING | SORT_FLAG_CASE);
$expected = ['[PHP Modules]', ...$modules, '', '[Zend Modules]', ...$engine, ''];
exec(escapeshellarg(PHP_BINARY) . ' -n -m', $lines, $status);
var_dump($status, $lines === $expected);
if ($lines !== $expected) {
    var_dump($lines);
}
