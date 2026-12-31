#[test]
fn json_encode_depth() {
    super::Case::new(
        "recursion/json_encode_depth.php",
        r#"<?php
// requires: json
// json_encoder.c:116: a native stack overflow is reported as JSON_ERROR_DEPTH
class Node { public $next; }
$first = new Node();
$node = $first;
for ($i = 0; $i < 30000; $i++) {
    $new = new Node();
    $node->next = $new;
    $node = $new;
}
var_dump(json_encode($first, depth: 500000));
var_dump(json_last_error());
var_dump(json_last_error_msg());
while ($next = $first->next) {
    $first->next = $next->next;
}
"#,
    )
    .with_script()
    .check(
        b"bool(false)\nint(1)\nstring(28) \"Maximum stack depth exceeded\"\n",
        0,
    );
}

// The native stack guard is calibrated for optimized frames.
#[cfg(not(debug_assertions))]
#[test]
fn serialize_depth() {
    super::Case::new("recursion/serialize_depth.php", r#"<?php
// var.c:1076: serialize() raises the maximum call stack size Error instead of
// overflowing the native stack. The size depends on the machine, so only the
// shape of the message is asserted.
class Node { public $next; }
$first = new Node();
$node = $first;
for ($i = 0; $i < 30000; $i++) {
    $new = new Node();
    $node->next = $new;
    $node = $new;
}
try {
    serialize($first);
} catch (Error $e) {
    $ok = preg_match(
        '/^Maximum call stack size of \d+ bytes \(zend\.max_allowed_stack_size - zend\.reserved_stack_size\) reached\. Infinite recursion\?$/',
        $e->getMessage()
    );
    var_dump($ok);
    var_dump(get_class($e));
}
while ($next = $first->next) {
    $first->next = $next->next;
}
"#)
        .with_script()
        .check(b"int(1)\nstring(5) \"Error\"\n", 0);
}

#[test]
fn var_dump_depth() {
    super::Case::new(
        "recursion/var_dump_depth.php",
        r#"<?php
// var.c:45/265: an element met below the stack limit prints "nesting level
// too deep" instead of recursing. The depth at which that happens is machine
// dependent, so only the presence of the guard text is asserted.
ini_set('memory_limit', '-1');
$a = [];
for ($i = 0; $i < 50000; $i++) {
    $a = [$a];
}
ob_start();
var_dump($a);
$dump = ob_get_clean();

ob_start();
debug_zval_dump($a);
$debug = ob_get_clean();
var_dump(str_contains($dump, 'nesting level too deep'));
var_dump(str_contains($debug, 'nesting level too deep'));
"#,
    )
    .with_script()
    .check(b"bool(true)\nbool(true)\n", 0);
}
