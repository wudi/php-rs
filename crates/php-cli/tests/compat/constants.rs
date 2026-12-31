#[test]
fn const_expr_prop_on_non_object() {
    super::Case::new(
        "constants/const_expr_prop_on_non_object.php",
        r#"<?php
// Reading a property off a non-object inside a constant expression warns and
// yields null; only a non-enum object is fatal (ast.c:1202).
const A = __FILE__->foo;
var_dump(A);

const B = "str"->bar;
var_dump(B);

try {
    eval('class NotEnum { public $x = 1; } const C = (new NotEnum)->x;');
} catch (Error $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
"#,
    )
    .with_script()
    .check(
        r#"
Warning: Attempt to read property "foo" on string in @SCRIPT@ on line 4
NULL

Warning: Attempt to read property "bar" on string in @SCRIPT@ on line 7
NULL
Error: Fetching properties on non-enums in constant expressions is not allowed
"#
        .as_bytes(),
        0,
    );
}
