<?php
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
