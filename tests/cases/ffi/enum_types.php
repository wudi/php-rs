<?php
// requires: ffi

$ffi = FFI::cdef(<<<'C'
typedef enum __attribute__((packed)) Status Status;
enum Status {
    Failed = -1,
    Ready = (1 << 6) + 1,
    Next,
    Ascii = 'A'
};
enum Counter { Count = (1 << 1) + 1, Following };
enum Limits { Bounded = 0xffffffffffffffff, Unsigned = 0xffffffffffffffffULL };
struct Report {
    Status status;
    uint32_t counters[Count];
    const uint16_t version;
};
enum Pending;
enum Plain;
enum __attribute__((packed)) Plain { Ordinary = 1 };
typedef char _Alignas(int) AlignedChar;
typedef unsigned int Byte __attribute__((mode(QI)));
C);

$type = $ffi->type('Status');
var_dump($type->getName(), $type->getKind() === FFI\CType::TYPE_ENUM);
var_dump($type->getEnumKind() === FFI\CType::TYPE_SINT8, $type->getSize(), $type->getAlignment());
var_dump($ffi->type('enum Plain')->getEnumKind() === FFI\CType::TYPE_UINT32);
var_dump($ffi->Failed, $ffi->Ready, $ffi->Next, $ffi->Ascii, $ffi->Following);
var_dump($ffi->Bounded, $ffi->Unsigned);
$report = $ffi->new('struct Report');
$report->status = $ffi->Failed;
$report->counters[$ffi->Count - 1] = 901;
var_dump($report->status, $report->counters[2], FFI::sizeof($report));
$status = $ffi->new($type);
$status->cdata = $ffi->Ready;
var_dump($status->cdata);
$aligned = $ffi->type('struct { char padding; AlignedChar data; Byte tail; }');
var_dump($aligned->getStructFieldOffset('data'), $aligned->getStructFieldOffset('tail'));
var_dump($aligned->getSize(), $ffi->type('Byte')->getKind() === FFI\CType::TYPE_UINT8);

$pointerSlots = $ffi->new('const int *[1]');
$pointerSlots[0] = null;
var_dump($pointerSlots[0]);
foreach ([
    fn() => $report->version = 2,
    fn() => $ffi->new('enum Pending'),
    fn() => FFI::cdef()->new('int[Count]'),
    fn() => $ffi->Ready = 9,
] as $operation) {
    try {
        $operation();
    } catch (FFI\Exception $exception) {
        echo get_class($exception), ': ', $exception->getMessage(), "\n";
    }
}
