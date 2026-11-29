<?php
// requires: ffi

$ffi = FFI::cdef();
$type = $ffi->type('int[2]');
$allocation = $ffi->new($type);
foreach ([$ffi, $type, $allocation] as $value) {
    try {
        serialize($value);
    } catch (Exception $exception) {
        echo $exception->getMessage(), "\n";
    }
}
