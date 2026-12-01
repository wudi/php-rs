<?php
// requires: ffi

$ffi = FFI::cdef(<<<'C'
union Frame {
    struct __attribute__((packed)) {
        unsigned int version:3;
        unsigned int :2;
        signed int correction:6;
        unsigned int ready:1;
        unsigned int :0;
        unsigned int sequence:4;
    } header;
    unsigned char bytes[2];
};
enum State { Invalid = -1, Ready = 1 };
struct Counter {
    unsigned int prefix;
    enum State state:3;
    bool ready:1;
};
C);

$frame = $ffi->new('union Frame');
$header = $frame->header;
$header->version = 6;
$header->correction = -17;
$header->ready = 1;
$header->sequence = 15;
var_dump($header->sequence++, $header->sequence, ++$header->version, $header->version);
$header->correction += 7;
var_dump($header->correction, $header->ready);
echo bin2hex(FFI::string($frame->bytes, 2)), "\n";
$frame->bytes[1] = 0x53;
var_dump($header->correction, $header->ready, $header->sequence);

$header->ready = 1;
$value =& $header->ready;
$value = 0;
var_dump($header->ready, $value);
$type = FFI::typeof($header);
var_dump($type->getSize(), $type->getAlignment());
var_dump($type->getStructFieldOffset('sequence'), $type->getStructFieldType('correction')->getName());
var_dump($header);

$counter = $ffi->new('struct Counter');
$counter->prefix = 0x12;
$counter->state = -1;
$counter->ready = true;
$type = FFI::typeof($counter);
var_dump($type->getStructFieldNames(), $type->getStructFieldOffset('state'));
var_dump($counter->prefix, $counter->state, $counter->ready);

foreach ([
    'struct { int value:0; }',
    'struct { unsigned int value:33; }',
    'struct { unsigned int value:2; unsigned int value:3; }',
] as $declaration) {
    try {
        $ffi->type($declaration);
    } catch (FFI\ParserException $exception) {
        echo $exception->getMessage(), "\n";
    }
}
