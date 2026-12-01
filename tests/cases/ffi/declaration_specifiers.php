<?php
// requires: ffi

$ffi = FFI::cdef(<<<'C'
auto int ignored_auto;
int register ignored_register;
int unsigned static ignored_order;
static __inline__ void ignored_inline(void);
_Noreturn static void ignored_noreturn(void);
typedef _Atomic unsigned int Sequence;
typedef int unsigned _Atomic Sequence;
typedef int *Pointer;
typedef void *Pointer;
typedef int Row[2];
typedef const int Row[2];
typedef struct Entry { Sequence sequence; Row values; } Entry;
typedef struct Entry Entry;
int abs(int);
extern signed int abs(signed int);
C);

$entry = $ffi->new('Entry');
$entry->sequence = 42;
$entry->values[1] = $ffi->abs(-7);
var_dump($entry->sequence, $entry->values[1], $ffi->type('Pointer')->getName());

foreach ([
    'typedef int Id; typedef unsigned int Id;',
    'typedef int Id; typedef const int Id;',
    'typedef int Row[2]; typedef int Row[3];',
    'typedef struct { int value; } Entry; typedef struct { int value; } Entry;',
    'typedef int Local; static int Local;',
    'auto register int local;',
] as $declaration) {
    try {
        FFI::cdef($declaration);
    } catch (FFI\ParserException $exception) {
        echo $exception->getMessage(), "\n";
    }
}
