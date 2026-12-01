<?php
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
