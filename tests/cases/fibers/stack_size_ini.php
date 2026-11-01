<?php
// fiber.stack_size (OnUpdateFiberStackSize, zend.c:240): the default is empty,
// a negative value is refused with a warning and keeps the old value, and a
// too-small value makes Fiber::start() throw with the minimum size.
var_dump(ini_get("fiber.stack_size"));
ini_set("fiber.stack_size", "");
var_dump(ini_get("fiber.stack_size"));
$f = new Fiber(function () {});
try {
    $f->start();
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
ini_set("fiber.stack_size", "-1");
var_dump(ini_get("fiber.stack_size"));
ini_set("fiber.stack_size", "1M");
var_dump(ini_get("fiber.stack_size"));
ini_set("fiber.stack_size", "65536");
var_dump(ini_get("fiber.stack_size"));
