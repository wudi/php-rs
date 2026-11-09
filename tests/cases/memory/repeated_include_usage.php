<?php
// Bug #79514: a failed include and the first builtin call must not leave
// engine bookkeeping charged to memory_get_usage().
$filename = __DIR__ . '/repeated_include_usage.doesnotexist';
@include $filename;
$mem1 = memory_get_usage();
@include $filename;
$mem2 = memory_get_usage();
var_dump($mem1 === $mem2);
