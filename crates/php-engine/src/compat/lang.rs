#[test]
fn cast_with_whitespace() {
    super::assert_php(
        r#"<?php
var_dump(( InT	) "42", ( BoOl ) 1, ( ArRaY ) "x", ( StRiNg ) 7);
( VoId ) printf("ran\n");
"#,
        b"int(42)\nbool(true)\narray(1) {\n  [0]=>\n  string(1) \"x\"\n}\nstring(1) \"7\"\nran\n",
        0,
    );
}

#[test]
fn compare_dynamic_props_stack() {
    super::assert_php(
        r#"<?php
// GH-18572: either the object handler or the property hash comparison
// can hit the stack limit first, depending on the initial stack position.
#[AllowDynamicProperties]
class Node {
    public $next;
}
$first = new Node();
$first->previous = $first;
$first->next = $first;
$cur = $first;
for ($i = 0; $i < 50000; $i++) {
    $new = new Node();
    $new->previous = $cur;
    $cur->next = $new;
    $new->next = $first;
    $first->previous = $new;
    $cur = $new;
}
try {
    $first == $cur;
    throw new Exception("Expected a comparison stack error");
} catch (Error $e) {
    if (!in_array($e->getMessage(), [
        'Maximum call stack size reached during comparison',
        'Maximum call stack size reached during object comparison',
    ], true)) {
        throw $e;
    }
    echo "Comparison reached the stack limit\n";
}
"#,
        b"Comparison reached the stack limit\n",
        0,
    );
}

#[test]
fn many_args() {
    super::assert_php(
        r#"<?php
// more arguments than an 8-bit SEND slot held: every parameter, including
// the 300th by-ref one, must still bind
$params = implode(',', array_map(fn($i) => "\$a$i", range(1, 299))) . ', &$last';
eval("function f($params) { \$last = 'changed'; }");
$args = array_fill(0, 299, 'x');
$last = 'orig';
$call = 'f(' . implode(',', array_map(fn($i) => "\$args[$i]", range(0, 298))) . ', $last);';
eval($call);
var_dump($last, $args[298]);
"#,
        b"string(7) \"changed\"\nstring(1) \"x\"\n",
        0,
    );
}

#[test]
fn namespace_relative_keyword_case() {
    super::assert_php(
        r#"<?php
namespace RelativeKeywordCase;

const VALUE = "constant";
function name(): string {
    return "function";
}
class Sample {
    public static function name(): string {
        return "class";
    }
}

echo NameSpace\VALUE, "\n";
echo NAMESPACE\name(), "\n";
echo nAmEsPaCe\Sample::name(), "\n";
"#,
        b"constant\nfunction\nclass\n",
        0,
    );
}
