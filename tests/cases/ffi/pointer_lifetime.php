<?php
// requires: ffi

$ffi = FFI::cdef('typedef struct { int *sample; unsigned char marker; } Sample;');
$owned = $ffi->new('int');
$owned->cdata = 31;
$slot = $ffi->new('int*[2]');
$slot[0] = FFI::addr($owned);
$copy = $slot[0];
$slot[0] = null;
var_dump($slot[0], $copy[0], $copy == FFI::addr($owned));
$copy[0] += 11;
var_dump($owned->cdata);

$slot[1] = $ffi->new('int[1]', false);
$slot[1][0] = 82;
$record = $ffi->new('Sample');
$record->sample = $slot[1];
$record->marker = 7;
$another = $ffi->new('Sample');
FFI::memcpy($another, $record, FFI::sizeof($record));
var_dump($another->sample == $slot[1], $another->sample[0], $another->marker);

FFI::free($slot[1]);
var_dump($slot[1]);
$record->sample = null;
$another->sample = null;

$manual = $ffi->new('int[2]', false);
$manual[1] = 16;
var_dump($manual[1]);
FFI::free($manual);
try {
    $manual[1] = 0;
} catch (FFI\Exception $exception) {
    echo $exception->getMessage(), "\n";
}

try {
    FFI::free($owned);
} catch (FFI\Exception $exception) {
    echo $exception->getMessage(), "\n";
}

$pointer = FFI::addr($ffi->new('int'));
$pointer[0] = 17;
$pointerToPointer = FFI::addr($pointer);
$pointerToPointer[0][0] += 3;
var_dump($pointer[0], $pointerToPointer[0] == $pointer);
