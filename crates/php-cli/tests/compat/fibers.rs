#[test]
fn stack_size_ini() {
    super::Case::new(
        "fibers/stack_size_ini.php",
        r#"<?php
// fiber.stack_size (OnUpdateFiberStackSize): the default is empty,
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
"#,
    )
    .check(
        r#"string(0) ""
string(0) ""
Fiber stack size is too small, it needs to be at least 32768 bytes

Warning: fiber.stack_size must be a positive number in Standard input code on line 14
string(0) ""
string(2) "1M"
string(5) "65536"
"#
        .as_bytes(),
        0,
    );
}
