<?php
// requires: ctype

foreach (['ctype_alpha', 'ctype_digit', 'strlen', 'sort', 'array_multisort'] as $name) {
    $function = new ReflectionFunction($name);
    echo json_encode([
        $function->getName(),
        $function->getExtensionName(),
        $function->getNumberOfRequiredParameters(),
        (string) $function->getReturnType(),
        array_map(static function (ReflectionParameter $parameter): array {
            $hasDefault = $parameter->isDefaultValueAvailable();
            return [
                $parameter->getName(),
                (string) $parameter->getType(),
                $parameter->isPassedByReference(),
                $parameter->canBePassedByValue(),
                $parameter->isVariadic(),
                $hasDefault ? $parameter->getDefaultValue() : null,
                $hasDefault && $parameter->isDefaultValueConstant() ? $parameter->getDefaultValueConstantName() : null,
            ];
        }, $function->getParameters()),
    ]), "\n";
}

var_dump(ctype_alpha(text: 'abc'), ctype_digit(text: '123'), strlen(string: 'abc'));
$values = ['c', 'a', 'b'];
var_dump(sort(array: $values), $values);
var_dump(array_multisort([3, 1, 2], SORT_ASC));
var_dump(is_string(show_source(filename: __FILE__, return: true)));
var_dump(json_decode(json: '{"answer":42}', associative: true));

$method = new ReflectionMethod(JsonSerializable::class, 'jsonSerialize');
var_dump($method->isAbstract(), $method->hasReturnType(), (string) $method->getTentativeReturnType());
var_dump((new DateTimeZone('UTC'))->getName());
