<?php
// requires: ffi

$ffi = FFI::cdef(<<<'C'
typedef uint16_t Channel;
struct Point {
    int16_t x, y;
};
typedef struct {
    char tag;
    struct Point points[2];
    union {
        Channel channel;
        uint8_t octets[2];
    } payload;
} Packet;
C);

$packet = $ffi->new('Packet');
$type = FFI::typeof($packet);
echo $type->getName(), "\n";
var_dump($type->getKind() === FFI\CType::TYPE_STRUCT);
var_dump(FFI::sizeof($packet), FFI::alignof($packet));
var_dump($type->getStructFieldNames(), $type->getStructFieldOffset('points'), $type->getStructFieldOffset('payload'));
$payload = $type->getStructFieldType('payload');
var_dump($payload->getAttributes() & FFI\CType::ATTR_UNION);
var_dump($payload->getStructFieldOffset('channel'), $payload->getStructFieldOffset('octets'));

$packet->tag = 'P';
$packet->points[1]->x = -15;
$row = $packet->points[1];
$row->y = 32;
FFI::addr($row)->x += 2;
var_dump($packet->tag, $packet->points[1]->x, $packet->points[1]->y);
$packet->payload->channel = 65535;
var_dump($packet->payload->octets[0], $packet->payload->octets[1]);

$packed = $ffi->type('struct __attribute__((packed)) {char tag; uint32_t value;}');
$aligned = $ffi->type('struct {char tag; uint32_t value __attribute__((aligned(16)));}');
var_dump($packed->getSize(), $packed->getAlignment(), $packed->getStructFieldOffset('value'));
var_dump($aligned->getSize(), $aligned->getAlignment(), $aligned->getStructFieldOffset('value'));
$pointers = $ffi->type('uint8_t (*[2])[4]');
var_dump($pointers->getName(), $pointers->getArrayElementType()->getPointerType()->getArrayLength());

try {
    FFI::cdef()->new('Packet');
} catch (FFI\ParserException $exception) {
    echo $exception->getMessage(), "\n";
}
try {
    $packet->missing = 1;
} catch (FFI\Exception $exception) {
    echo $exception->getMessage(), "\n";
}
