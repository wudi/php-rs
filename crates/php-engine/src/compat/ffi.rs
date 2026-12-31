#[test]
fn bit_fields() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"int(15)
int(0)
int(7)
int(7)
int(-10)
int(1)
c70e
int(30)
int(0)
int(5)
int(1)
int(0)
int(2)
int(1)
int(0)
string(7) "int32_t"
object(FFI\CData:struct <anonymous>)#3 (4) {
  ["version"]=>
  int(7)
  ["correction"]=>
  int(30)
  ["ready"]=>
  int(1)
  ["sequence"]=>
  int(5)
}
array(3) {
  [0]=>
  string(6) "prefix"
  [1]=>
  string(5) "state"
  [2]=>
  string(5) "ready"
}
int(4)
int(31)
int(7)
int(1)
Zero width in bit-field "value" at line 1
Width of "value" exceeds its type at line 1
Duplicate field name "value" at line 1
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn byte_compare() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"int(1)
int(0)
int(0)
int(-1)
int(0)
attempt to read over string boundary
Attempt to read over string boundary
attempt to read over data boundary
Attempt to read over data boundary
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn declaration_specifiers() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"int(42)
int(7)
string(8) "int32_t*"
Redeclaration of "Id" at line 1
Redeclaration of "Id" at line 1
Redeclaration of "Row" at line 1
Redeclaration of "Entry" at line 1
Redeclaration of "Local" at line 1
unexpected 'register' at line 1
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn enum_types() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"string(11) "enum Status"
bool(true)
bool(true)
int(1)
int(1)
bool(true)
int(-1)
int(65)
int(66)
int(65)
int(4)
int(9223372036854775807)
int(-1)
int(-1)
int(901)
int(20)
int(65)
int(4)
int(5)
int(8)
bool(true)
NULL
FFI\Exception: Attempt to assign read-only field 'version'
FFI\ParserException: Incomplete enum "Pending" at line 1
FFI\ParserException: Unsupported array index type at line 1
FFI\Exception: Attempt to assign undefined C variable 'Ready'
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn flexible_arrays() {
    super::assert_php(
        r#"<?php
// requires: ffi

$ffi = FFI::cdef(<<<'C'
typedef char Payload[];
typedef char (*PayloadPtr)[];
typedef void (*Visit)(char[*][*], Payload);
struct Message {
    char version;
    int code;
    Payload text;
};
struct FixedZero {
    char empty[0];
    char tag;
};
struct Padded {
    char marker;
    struct { int code; char text[]; };
};
C);

$type = $ffi->type('struct Message');
$payload = $type->getStructFieldType('text');
var_dump($type->getSize(), $type->getAlignment(), $type->getStructFieldOffset('text'));
var_dump($payload->getName(), $payload->getArrayLength(), $payload->getAttributes());
var_dump($ffi->type('PayloadPtr')->getName());
$padded = $ffi->type('struct Padded');
var_dump($padded->getSize(), $padded->getStructFieldOffset('code'), $padded->getStructFieldOffset('text'));
$zero = $ffi->type('struct FixedZero')->getStructFieldType('empty');
var_dump($zero->getName(), $zero->getAttributes());
var_dump(FFI::arrayType($zero, [2])->getName());

$prototype = $ffi->type('Visit')->getPointerType();
$parameter = $prototype->getFuncParameterType(0);
var_dump($parameter->getName(), $parameter->getAlignment(), $parameter->getAttributes());
var_dump($prototype->getFuncParameterType(1)->getAttributes());

$buffer = $ffi->new('char[16]');
$message = $ffi->cast($type, $buffer);
$message->version = 'A';
$message->code = 42;
$message->text[0] = 'o';
$message->text[1] = 'k';
$view = $message->text;
var_dump($message->code, $view[1], count($view));
var_dump(FFI::string($view), $buffer[$type->getStructFieldOffset('text')]);
foreach ($view as $character) {
    echo $character;
}

$dynamic = FFI::arrayType($ffi->type('char'), [0]);
var_dump($dynamic->getName(), $dynamic->getAttributes() & FFI\CType::ATTR_INCOMPLETE_ARRAY);
try {
    FFI::arrayType($dynamic, [2]);
} catch (FFI\Exception $exception) {
    echo $exception->getMessage(), "\n";
}

var_dump($ffi->type('char[const static 2]')->getName());
foreach (['char[static]', 'char[static *]', 'char[static const static 2]'] as $declaration) {
    try {
        $ffi->type($declaration);
    } catch (FFI\ParserException $exception) {
        echo $exception->getMessage(), "\n";
    }
}
"#,
        r#"int(8)
int(4)
int(8)
string(6) "char[]"
int(0)
int(1032)
string(9) "char(*)[]"
int(8)
int(4)
int(8)
string(7) "char[0]"
int(1024)
string(10) "char[2][0]"
string(10) "char(*)[*]"
int(1)
int(1040)
int(1024)
int(42)
string(1) "k"
int(0)
string(2) "ok"
string(1) "o"
string(6) "char[]"
int(8)
Only the leftmost array can be undimensioned
string(7) "char[2]"
unexpected ']' at line 1
unexpected ']' at line 1
unexpected 'static' at line 1
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn iteration() {
    super::assert_php(
        r#"<?php
// requires: ffi

$ffi = FFI::cdef();
$array = $ffi->new('int[3]');
$array[0] = 1;
$array[1] = 2;
foreach ($array as $key => $value) {
    if ($key === 0) {
        $array[2] = 3;
    }
    var_dump($key, $value);
}

$views = [];
foreach ($array as $key => &$value) {
    $value->cdata *= 10;
    $views[$key] =& $value;
}
$value = null;
unset($value);
$views[0]->cdata += 5;
var_dump($array, $views[2]);

$matrix = $ffi->new('int[2][2]');
$matrix[1][0] = 6;
foreach ($matrix as $row) {
    $row[0] += 1;
}
var_dump($matrix[0][0], $matrix[1][0]);

try {
    foreach ($ffi->new('int') as $value) {
        var_dump($value);
    }
} catch (FFI\Exception $exception) {
    echo $exception->getMessage(), "\n";
}
"#,
        r#"int(0)
int(1)
int(1)
int(2)
int(2)
int(3)
object(FFI\CData:int32_t[3])#2 (3) {
  [0]=>
  int(15)
  [1]=>
  int(20)
  [2]=>
  int(30)
}
NULL
int(1)
int(7)
Attempt to iterate on non C array
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn pointer_distance() {
    super::assert_php(
        r#"<?php
// requires: ffi

$ffi = FFI::cdef();
$values = $ffi->new('int[8]');
for ($i = 0; $i < 8; ++$i) {
    $values[$i] = $i * 10;
}
$left = $values + 1;
$right = $values + 6;
var_dump($right - $left, $left - $right, $right - $values, $values - $right);
var_dump(($values + 8) - $left, $right[0]);

$constant = $ffi->cast('const int *', $right);
var_dump($constant - $left, $left - $constant);
$grid = $ffi->new('int[3][2]');
var_dump(($grid + 3) - ($grid + 1));

$null = $ffi->cast('int *', null);
var_dump($null - $null);

$bytes = $ffi->cast('char *', $right);
$fallback = $right - $bytes;
var_dump($fallback[0]);
"#,
        r#"int(5)
int(-5)
int(6)
int(-6)
int(7)
int(60)
int(5)
int(-5)
int(2)
int(0)

Warning: Object of class FFI\CData could not be converted to int in /case.php on line 23
int(50)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn pointer_lifetime() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"NULL
int(31)
bool(true)
int(42)
bool(true)
int(82)
int(7)
NULL
int(16)
Use after free()
free() non a C pointer
int(20)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn record_layout() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"struct <anonymous>
bool(true)
int(12)
int(2)
array(3) {
  [0]=>
  string(3) "tag"
  [1]=>
  string(6) "points"
  [2]=>
  string(7) "payload"
}
int(2)
int(10)
int(32)
int(0)
int(0)
string(1) "P"
int(-13)
int(32)
int(255)
int(255)
int(5)
int(1)
int(1)
int(32)
int(16)
int(16)
string(16) "uint8_t(*[2])[4]"
int(4)
Undefined C type "Packet" at line 1
Attempt to assign undefined field 'missing' of C struct/union
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn recursive_records() {
    super::assert_php(
        r#"<?php
// requires: ffi

$ffi = FFI::cdef(<<<'C'
typedef struct Node Node;
typedef struct Peer Peer;
typedef struct Missing Missing;
struct Node {
    int value;
    Node *next;
    Peer *peer;
};
struct Peer {
    int value;
    Node *node;
};
C);

$nodeType = $ffi->type('Node');
$peerType = $nodeType->getStructFieldType('peer')->getPointerType();
$nextType = $nodeType->getStructFieldType('next');
$missing = $ffi->type('Missing *')->getPointerType();
var_dump($missing->getName(), $missing->getSize(), $missing->getStructFieldNames());
try {
    $ffi->type('Missing');
} catch (FFI\ParserException $exception) {
    echo $exception->getMessage(), "\n";
}

$node = $ffi->new($nodeType);
$peer = $ffi->new($peerType);
$nodes = $ffi->new('Node[2]');

var_dump($nextType->getPointerType()->getStructFieldNames());
$node->value = 7;
$peer->value = 11;
$node->peer = FFI::addr($peer);
$peer->node = FFI::addr($node);
$node->next = FFI::addr($nodes[1]);
$node->next->value = 23;
var_dump($node->peer->value, $node->peer->node->value, $node->next[0]->value, $nodes[1]->value);

$clone = FFI::cdef('struct Node {int value; struct Node *next; struct Peer *peer;};'
    . 'struct Peer {int value; struct Node *node;};');
$alias = $clone->new('struct Node');
try {
    $alias->next = FFI::addr($node);
} catch (FFI\Exception $exception) {
    echo $exception->getMessage(), "\n";
}

$packedScope = FFI::cdef('struct __attribute__((packed, aligned(16))) Packed;'
    . 'struct Packed {char tag; int value;};');
$packed = $packedScope->type('struct Packed');
var_dump($packed->getSize(), $packed->getAlignment(), $packed->getStructFieldOffset('value'));
"#,
        r#"string(14) "struct Missing"
int(0)
array(0) {
}
Incomplete struct "Missing" at line 1
array(3) {
  [0]=>
  string(5) "value"
  [1]=>
  string(4) "next"
  [2]=>
  string(4) "peer"
}
int(11)
int(7)
int(23)
int(23)
Incompatible types when assigning to type 'struct Node*' from type 'struct Node*'
int(5)
int(16)
int(1)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn serialization() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"Serialization of 'FFI' is not allowed
Serialization of 'FFI\CType' is not allowed
Serialization of 'FFI\CData' is not allowed
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn typed_storage() {
    super::assert_php(
        r#"<?php
// requires: ffi

$ffi = FFI::cdef();
$element = $ffi->type('uint16_t');
$matrixType = FFI::arrayType($element, [2, 3]);
$matrix = $ffi->new($matrixType);
echo $matrixType->getName(), "\n";
var_dump($matrixType->getKind() === FFI\CType::TYPE_ARRAY);
var_dump($matrixType->getArrayLength(), $matrixType->getArrayElementType()->getArrayLength());
var_dump(FFI::typeof($matrix)->getName(), FFI::sizeof($matrix), FFI::alignof($matrix), count($matrix));
var_dump(is_countable($matrix), $matrix instanceof Countable);
var_dump(sizeof($matrix), count($matrix, COUNT_NORMAL));

$row = $matrix[1];
$row[0] = 65537;
$row[1] = 19;
$matrix[0] = $row;
$view = $row + 1;
$view[0] = 23;
var_dump($matrix[0][0], $matrix[0][1], $matrix[1][1]);
var_dump(FFI::typeof($view)->getPointerType()->getName(), FFI::isNull($view));
var_dump(FFI::isNull($ffi->new('int*')));

$buffer = $ffi->new('char[5]');
FFI::memcpy($buffer, "AB\0C", 4);
var_dump(FFI::string($buffer));
$bytes = $ffi->cast('uint8_t[5]', $buffer);
$bytes[1] = 255;
FFI::memset($buffer + 3, ord('!'), 1);
var_dump(bin2hex(FFI::string($buffer, 5)));
var_dump(FFI::memcmp($buffer, "A\xff\0!\0", 5));

$number = $ffi->new('float');
$number->cdata = 2.75;
FFI::addr($number)[0] = 5.5;
var_dump($number->cdata);
echo $number, "\n";

$flags = $ffi->new('bool[2]');
$flags[0] = '0';
$flags[1] = 'yes';
var_dump($flags[0], $flags[1]);

foreach ([fn() => $matrix[2], fn() => FFI::string($buffer, 6)] as $operation) {
    try {
        $operation();
    } catch (FFI\Exception $exception) {
        echo $exception->getMessage(), "\n";
    }
}
"#,
        r#"uint16_t[2][3]
bool(true)
int(2)
int(3)
string(14) "uint16_t[2][3]"
int(12)
int(2)
int(2)
bool(true)
bool(false)
int(2)
int(2)
int(1)
int(19)
int(23)
string(8) "uint16_t"
bool(false)
bool(true)
string(2) "AB"
string(10) "41ff002100"
int(0)
float(5.5)
5.5
bool(false)
bool(true)
C array index out of bounds
attempt to read over data boundary
"#
        .as_bytes(),
        0,
    );
}
