#[test]
fn eval() {
    super::assert_php(
        r#"<?php
$x = 5;
$r = eval('return $x * 2;');
echo $r, "\n";
eval('$y = "set by eval";');
echo $y, "\n";
$c = 0;
eval('if (true) { $c = 1; }');
echo $c, "\n";
"#,
        b"10\nset by eval\n1\n",
        0,
    );
}

#[test]
fn eval_syntax_errors() {
    super::assert_php(
        r#"<?php
$bad = [
    'if(1 > 2',
    '[1, 2,',
    "if(1) { echo 'hello'; ",
    '(1 + 2));',
    '[1, 2]]',
    'if (1) { } }',
    '(1 + 2];',
    '[1, 2)];',
    "if(1) { echo 'a'; )}",
    "if(1 > 2) {\n  echo '1';",
    "[1,\n2,\n3,",
    "{\n  echo '1';\n echo '2';",
    "(1 +\n 2 +\n 3))",
    "[1,\n2,\n3]];",
    "if (1)\n  {\n    }}",
    "(1 +\n\n 2])",
    "[1,\n2,\n3)]",
    "if(1) {\n  echo 'a';\n)}",
];
foreach ($bad as $code) {
    try {
        eval($code);
    } catch (ParseError $e) {
        echo $e->getMessage(), "\n";
    }
}
"#,
        r#"Unclosed '('
Unclosed '['
Unclosed '{'
Unmatched ')'
Unmatched ']'
Unmatched '}'
Unclosed '(' does not match ']'
Unclosed '[' does not match ')'
Unclosed '{' does not match ')'
Unclosed '{' on line 1
Unclosed '[' on line 1
Unclosed '{' on line 1
Unmatched ')'
Unmatched ']'
Unmatched '}'
Unclosed '(' on line 1 does not match ']'
Unclosed '[' on line 1 does not match ')'
Unclosed '{' on line 1 does not match ')'
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn exit_float_status() {
    super::assert_php(
        r#"<?php
exit(15.5);
"#,
        b"\nDeprecated: Implicit conversion from float 15.5 to int loses precision in /case.php on line 2\n",
        15,
    );
}

#[test]
fn hello() {
    super::assert_php(
        r#"<?php
echo "Hello, World!\n";
echo 1 + 2 * 3, "\n";
echo 10 / 4, "\n";
echo 7 % 3, "\n";
echo 2 ** 10, "\n";
$x = 5;
$y = $x * 2;
echo "x=$x y=$y\n";
$a = [1, 2, 3];
$a[] = 4;
echo count($a), "\n";
if ($x > 3) { echo "big\n"; } else { echo "small\n"; }
$n = 0;
while ($n < 3) { echo "n=$n\n"; $n = $n + 1; }
for ($i = 0; $i < 3; $i++) { echo "i=$i\n"; }
echo "a: ", $a[1], " ", $a[3], "\n";
$s = "abc" . "def";
echo $s, "\n";
"#,
        b"Hello, World!\n7\n2.5\n1\n1024\nx=5 y=10\n4\nbig\nn=0\nn=1\nn=2\ni=0\ni=1\ni=2\na: 2 4\nabcdef\n",
        0,
    );
}

#[test]
fn inc_helper() {
    super::assert_php(
        r#"<?php
$x = "set";
"#,
        b"",
        0,
    );
}

#[test]
fn jit_autoglobal_keeps_assigned_value() {
    super::assert_php(
        r#"<?php
// is_auto_global only calls the create hook for an inactive auto-global.
// Assigning $_REQUEST/$_ENV in the main script activates them, so a later
// include/eval that first names the superglobal must not rebuild the value
// from $_GET/$_POST/$_COOKIE (WordPress's wp_magic_quotes does exactly this).
$_GET = array('a' => '1');
$_POST = array();
$_COOKIE = array();
$_REQUEST = array('a' => '1', 'extra' => 'kept');
eval('var_dump($_REQUEST);');
var_dump($_REQUEST);

$_ENV = array('mine' => 'yes');
eval('var_dump($_ENV);');
var_dump($_ENV);
"#,
        r#"array(2) {
  ["a"]=>
  string(1) "1"
  ["extra"]=>
  string(4) "kept"
}
array(2) {
  ["a"]=>
  string(1) "1"
  ["extra"]=>
  string(4) "kept"
}
array(1) {
  ["mine"]=>
  string(3) "yes"
}
array(1) {
  ["mine"]=>
  string(3) "yes"
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn object_handles() {
    super::assert_php(
        r#"<?php
$a = new stdClass();
$b = new stdClass();
var_dump($a, $b);
class T {}
var_dump(new T(), new T());
"#,
        b"object(stdClass)#1 (0) {\n}\nobject(stdClass)#2 (0) {\n}\nobject(T)#3 (0) {\n}\nobject(T)#4 (0) {\n}\n",
        0,
    );
}

#[test]
fn var_dump() {
    super::assert_php(
        r#"<?php
$a = [1, "two" => 2, 3.5, true, null];
var_dump($a);
var_dump(1.5, -0.0, "s");
$s = "x" . 1 . 2.5 . true;
var_dump($s);
"#,
        r#"array(5) {
  [0]=>
  int(1)
  ["two"]=>
  int(2)
  [1]=>
  float(3.5)
  [2]=>
  bool(true)
  [3]=>
  NULL
}
float(1.5)
float(-0)
string(1) "s"
string(6) "x12.51"
"#
        .as_bytes(),
        0,
    );
}
