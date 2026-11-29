<?php
// requires: ffi

$ffi = FFI::cdef();
$buffer = $ffi->new('unsigned char[4]');
FFI::memcpy($buffer, "\0\x80\xff\x20", 4);
var_dump(FFI::memcmp($buffer, "\0\x7f\xff\x20", 4));
var_dump(FFI::memcmp("\0\x80\xff\x20", $buffer, 4));
var_dump(FFI::memcmp($buffer, "\0\x80\xff\x21", 3));
var_dump(FFI::memcmp($buffer, "\0\x80\xff\x21", 4));
var_dump(FFI::memcmp('', $buffer, 0));

foreach ([['x', $buffer, 4], [$buffer, 'x', 4], [$buffer, '12345', 5], ['12345', $buffer, 5]] as [$left, $right, $size]) {
    try {
        FFI::memcmp($left, $right, $size);
    } catch (FFI\Exception $exception) {
        echo $exception->getMessage(), "\n";
    }
}
