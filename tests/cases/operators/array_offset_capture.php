<?php
// slow_index_convert_w: the array is separated before the offset
// conversion, and a warning handler that keeps a reference to it makes the
// write abandon (the "!= 1" refcount check).
set_error_handler(function ($code, $msg) {
    echo "Err: $msg\n";
    $GLOBALS[''] = $GLOBALS['y'];
});
function capture(&$s) {
    $s[100000000000000000000] = 1;
}
capture($y);
var_dump($y);

set_error_handler(function ($code, $msg) {
    echo "Err: $msg\n";
});
function plain(&$s) {
    $s[100000000000000000000] = 1;
}
plain($z);
var_dump($z);

// nested write through a shared array separates first as well
$shared = [];
$copy = $shared;
set_error_handler(function ($code, $msg) use (&$shared) {
    echo "Err: $msg\n";
    $shared[] = 'captured';
});
$shared[1.5] = 'x';
var_dump($shared, $copy);

// a nested dim: the handler's write abandons the whole path
$nested = [];
set_error_handler(function ($code, $msg) use (&$nested) {
    echo "Err: $msg\n";
    $nested[] = 'captured';
});
$nested[1.5][0] = 'x';
var_dump($nested);
restore_error_handler();
$read = [];
set_error_handler(function ($code, $msg) use (&$read) {
    echo "Err: $msg\n";
    $copyRead = $read;
});
$read[1.5][0] = 'x';
var_dump($read);
