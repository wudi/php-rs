<?php
// A parameter without a fetchable default throws from getDefaultValue(),
// isDefaultValueConstant() and getDefaultValueConstantName(): a required
// parameter, and an internal function carrying userland arginfo
function required($a) {}

foreach (['getDefaultValue', 'isDefaultValueConstant', 'getDefaultValueConstantName'] as $m) {
    try {
        var_dump((new ReflectionParameter('required', 'a'))->$m());
    } catch (ReflectionException $e) {
        echo $e->getMessage(), "\n";
    }
}

$closure = function ($b = 0) {};
$rp = (new ReflectionObject($closure))->getMethod('__invoke')->getParameters()[0];
var_dump($rp->isDefaultValueAvailable());
try {
    var_dump($rp->getDefaultValue());
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
echo (new ReflectionObject($closure))->getMethod('__invoke'), "\n";

// an internal function's arginfo default does resolve
$tz = (new ReflectionMethod('DateTimeZone', 'listIdentifiers'))->getParameters()[0];
var_dump($tz->isDefaultValueConstant(), $tz->getDefaultValueConstantName(), $tz->getDefaultValue());
