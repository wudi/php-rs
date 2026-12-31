#[test]
fn arithmetic_backedge() {
    super::assert_php(
        super::shared::CONTROL_FLOW_ARITHMETIC_BACKEDGE,
        r#"array(2) {
  [0]=>
  int(11250064994)
  [1]=>
  int(150000)
}
array(3) {
  [0]=>
  int(11249914996)
  [1]=>
  int(149999)
  [2]=>
  int(150000)
}
int(400001)
array(2) {
  [0]=>
  int(0)
  [1]=>
  NULL
}
array(2) {
  [0]=>
  float(9.223372036854776E+18)
  [1]=>
  int(1)
}
array(2) {
  [0]=>
  float(6.5)
  [1]=>
  string(1) "3"
}
array(2) {
  [0]=>
  int(6)
  [1]=>
  int(2)
}
int(3)
int(6)
int(8)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn boolean_consumers() {
    super::assert_php(
        super::shared::CONTROL_FLOW_BOOLEAN_CONSUMERS,
        r#"a:3:{i:0;a:5:{i:0;s:1:"0";i:1;N;i:2;s:3:"not";i:3;i:1;i:4;s:5:"mixed";}i:1;b:0;i:2;b:1;}
a:3:{i:0;a:4:{i:0;N;i:1;b:0;i:2;s:3:"not";i:3;s:0:"";}i:1;b:0;i:2;b:1;}
a:3:{i:0;a:5:{i:0;N;i:1;s:2:"or";i:2;b:1;i:3;N;i:4;s:5:"mixed";}i:1;b:1;i:2;b:0;}
a:3:{i:0;a:5:{i:0;s:1:"0";i:1;b:0;i:2;s:3:"not";i:3;i:1;i:4;s:5:"mixed";}i:1;b:0;i:2;b:1;}
a:3:{i:0;a:4:{i:0;b:0;i:1;b:0;i:2;s:3:"not";i:3;s:0:"";}i:1;b:0;i:2;b:1;}
a:3:{i:0;a:5:{i:0;b:0;i:1;s:2:"or";i:2;b:1;i:3;b:0;i:4;s:5:"mixed";}i:1;b:1;i:2;b:0;}
a:3:{i:0;a:5:{i:0;s:1:"0";i:1;s:2:"or";i:2;b:1;i:3;s:1:"0";i:4;s:5:"mixed";}i:1;b:1;i:2;b:0;}
a:3:{i:0;a:5:{i:0;b:1;i:1;s:2:"or";i:2;b:0;i:3;s:3:"not";i:4;s:0:"";}i:1;b:0;i:2;b:1;}
a:3:{i:0;a:7:{i:0;b:1;i:1;s:3:"and";i:2;s:2:"or";i:3;b:1;i:4;b:1;i:5;s:3:"yes";i:6;s:5:"mixed";}i:1;b:1;i:2;b:0;}
a:3:{i:0;a:5:{i:0;s:1:"0";i:1;i:0;i:2;s:3:"not";i:3;i:1;i:4;s:5:"mixed";}i:1;b:0;i:2;b:1;}
a:3:{i:0;a:4:{i:0;i:0;i:1;b:0;i:2;s:3:"not";i:3;s:0:"";}i:1;b:0;i:2;b:1;}
a:3:{i:0;a:5:{i:0;i:0;i:1;s:2:"or";i:2;b:1;i:3;i:0;i:4;s:5:"mixed";}i:1;b:1;i:2;b:0;}
a:3:{i:0;a:5:{i:0;s:1:"0";i:1;s:2:"or";i:2;i:3;i:3;s:1:"0";i:4;s:5:"mixed";}i:1;b:1;i:2;b:0;}
a:3:{i:0;a:5:{i:0;i:3;i:1;s:2:"or";i:2;b:0;i:3;s:3:"not";i:4;s:0:"";}i:1;b:0;i:2;b:1;}
a:3:{i:0;a:7:{i:0;i:3;i:1;s:3:"and";i:2;s:2:"or";i:3;b:1;i:4;i:3;i:5;s:3:"yes";i:6;s:5:"mixed";}i:1;b:1;i:2;b:0;}
a:3:{i:0;a:5:{i:0;s:1:"0";i:1;s:0:"";i:2;s:3:"not";i:3;i:1;i:4;s:5:"mixed";}i:1;b:0;i:2;b:1;}
a:3:{i:0;a:4:{i:0;s:0:"";i:1;b:0;i:2;s:3:"not";i:3;s:0:"";}i:1;b:0;i:2;b:1;}
a:3:{i:0;a:5:{i:0;s:0:"";i:1;s:2:"or";i:2;b:1;i:3;s:0:"";i:4;s:5:"mixed";}i:1;b:1;i:2;b:0;}
a:3:{i:0;a:5:{i:0;s:1:"0";i:1;s:1:"0";i:2;s:3:"not";i:3;i:1;i:4;s:5:"mixed";}i:1;b:0;i:2;b:1;}
a:3:{i:0;a:4:{i:0;s:1:"0";i:1;b:0;i:2;s:3:"not";i:3;s:0:"";}i:1;b:0;i:2;b:1;}
a:3:{i:0;a:5:{i:0;s:1:"0";i:1;s:2:"or";i:2;b:1;i:3;s:1:"0";i:4;s:5:"mixed";}i:1;b:1;i:2;b:0;}
a:3:{i:0;a:5:{i:0;s:1:"0";i:1;s:2:"or";i:2;s:2:"00";i:3;s:1:"0";i:4;s:5:"mixed";}i:1;b:1;i:2;b:0;}
a:3:{i:0;a:5:{i:0;s:2:"00";i:1;s:2:"or";i:2;b:0;i:3;s:3:"not";i:4;s:0:"";}i:1;b:0;i:2;b:1;}
a:3:{i:0;a:7:{i:0;s:2:"00";i:1;s:3:"and";i:2;s:2:"or";i:3;b:1;i:4;s:2:"00";i:5;s:3:"yes";i:6;s:5:"mixed";}i:1;b:1;i:2;b:0;}
a:3:{i:0;a:5:{i:0;s:1:"0";i:1;a:0:{}i:2;s:3:"not";i:3;i:1;i:4;s:5:"mixed";}i:1;b:0;i:2;b:1;}
a:3:{i:0;a:4:{i:0;a:0:{}i:1;b:0;i:2;s:3:"not";i:3;s:0:"";}i:1;b:0;i:2;b:1;}
a:3:{i:0;a:5:{i:0;a:0:{}i:1;s:2:"or";i:2;b:1;i:3;a:0:{}i:4;s:5:"mixed";}i:1;b:1;i:2;b:0;}
a:3:{i:0;a:5:{i:0;s:1:"0";i:1;s:2:"or";i:2;a:1:{i:0;i:1;}i:3;s:1:"0";i:4;s:5:"mixed";}i:1;b:1;i:2;b:0;}
a:3:{i:0;a:5:{i:0;a:1:{i:0;i:1;}i:1;s:2:"or";i:2;b:0;i:3;s:3:"not";i:4;s:0:"";}i:1;b:0;i:2;b:1;}
a:3:{i:0;a:7:{i:0;a:1:{i:0;i:1;}i:1;s:3:"and";i:2;s:2:"or";i:3;b:1;i:4;a:1:{i:0;i:1;}i:5;s:3:"yes";i:6;s:5:"mixed";}i:1;b:1;i:2;b:0;}
5000
"#.as_bytes(),
        0,
    );
}

#[test]
fn break_continue_parenthesized() {
    super::assert_php(
        r#"<?php

$out = [];
for ($i = 0; $i < 3; $i++) {
    for ($j = 0; $j < 3; $j++) {
        if ($i === 1 && $j === 1) {
            break(2);
        }
        $out[] = "$i-$j";
    }
}
echo implode(',', $out), "\n";

$out2 = [];
for ($i = 0; $i < 3; $i++) {
    for ($j = 0; $j < 3; $j++) {
        if ($j === 1) {
            continue(2);
        }
        $out2[] = "$i-$j";
    }
}
echo implode(',', $out2), "\n";

$out3 = [];
for ($i = 0; $i < 2; $i++) {
    for ($j = 0; $j < 2; $j++) {
        for ($k = 0; $k < 2; $k++) {
            if ($k === 1) {
                break((2));
            }
            $out3[] = "$i-$j-$k";
        }
    }
}
echo implode(',', $out3), "\n";
"#,
        b"0-0,0-1,0-2,1-0\n0-0,1-0,2-0\n0-0-0,1-0-0\n",
        0,
    );
}

#[test]
fn break_out_of_finally() {
    super::assert_php(
        r#"<?php
// The same rule for break: leaving the finally block is a compile error.
while (true) {
    try {
    } finally {
        break;
    }
}
echo "after\n";
"#,
        r#"
Fatal error: jump out of a finally block is disallowed in /case.php on line 6
Stack trace:
#0 {main}
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn counter_conditions() {
    super::assert_php(
        super::shared::CONTROL_FLOW_COUNTER_CONDITIONS,
        r#"array(3) {
  [0]=>
  int(2)
  [1]=>
  int(75)
  [2]=>
  int(3)
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(14)
  [2]=>
  string(1) "2"
}
array(3) {
  [0]=>
  int(2)
  [1]=>
  int(12)
  [2]=>
  float(2.5)
}
array(3) {
  [0]=>
  int(-9223372036854775808)
  [1]=>
  float(-1.8446744073709552E+19)
  [2]=>
  int(-9223372036854775807)
}
array(2) {
  [0]=>
  array(6) {
    [0]=>
    int(8)
    [1]=>
    int(7)
    [2]=>
    int(6)
    [3]=>
    int(5)
    [4]=>
    int(4)
    [5]=>
    int(3)
  }
  [1]=>
  int(2)
}
int(27)
int(27)
int(-1)
int(-1)
int(60000)
int(0)
bool(true)
int(8)
int(8)
5 4 3 2 int(1)
int(2)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn foreach() {
    super::assert_php(
        r#"<?php foreach ([10, 20, 30] as $v) { echo $v, " "; } echo "\n"; foreach ([1 => "a", "x" => "b"] as $k => $v) { echo "$k=$v "; }"#,
        b"10 20 30 \n1=a x=b ",
        0,
    );
}

#[test]
fn foreach_integer_reduction() {
    super::assert_php(
        super::shared::CONTROL_FLOW_FOREACH_INTEGER_REDUCTION,
        r#"array(2) {
  [0]=>
  int(0)
  [1]=>
  int(-1)
}
array(2) {
  [0]=>
  int(8396803)
  [1]=>
  int(4099)
}
array(2) {
  [0]=>
  int(-8396790)
  [1]=>
  int(4099)
}
array(2) {
  [0]=>
  int(8394745)
  [1]=>
  int(-7)
}
array(2) {
  [0]=>
  int(-8394732)
  [1]=>
  int(-7)
}
array(2) {
  [0]=>
  float(9.223372036854776E+18)
  [1]=>
  int(-5)
}
array(2) {
  [0]=>
  float(-9.223372036854776E+18)
  [1]=>
  int(-3)
}
array(2) {
  [0]=>
  int(-30)
  [1]=>
  int(5)
}
array(2) {
  [0]=>
  float(0)
  [1]=>
  int(0)
}
array(2) {
  [0]=>
  int(32)
  [1]=>
  int(7)
}
int(7)
Unsupported operand types: int + array
array(2) {
  [0]=>
  float(6.5)
  [1]=>
  int(3)
}
array(2) {
  [0]=>
  int(3)
  [1]=>
  array(0) {
  }
}
A non-numeric value encountered
array(2) {
  [0]=>
  int(60)
  [1]=>
  int(30)
}
array(2) {
  [0]=>
  int(18)
  [1]=>
  int(6)
}
int(12)
int(5)
int(8)
int(33)
int(6)
int(4)
int(8)
int(4)
int(34)
int(20)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn foreach_key_by_ref() {
    super::assert_php(
        r#"<?php
// `foreach ($a as &$k => $v)` is a compile error before the loop body runs
// (compile.c:6118); a list key is a different error.
foreach ([1, 2] as &$k => $v) {
    echo "unreachable\n";
}
"#,
        b"\nFatal error: Key element cannot be a reference in /case.php on line 4\nStack trace:\n#0 {main}\n",
        255,
    );
}

#[test]
fn foreach_list_key() {
    super::assert_php(
        r#"<?php
// `foreach ($a as [$k] => $v)` is rejected at compile time
foreach ([1, 2] as [$k] => $v) {
    echo "unreachable\n";
}
"#,
        b"\nFatal error: Cannot use list as key element in /case.php on line 3\nStack trace:\n#0 {main}\n",
        255,
    );
}

#[test]
fn foreach_recycled_snapshot() {
    super::assert_php(
        super::shared::CONTROL_FLOW_FOREACH_RECYCLED_SNAPSHOT,
        r#"3=x
A
B
key=y
A
B
release x
release y
NULL
array(0) {
}
visit first
release second
after loop
release first
after loop
3=x
release y
release x
NULL
array(0) {
}
visit first
release second
after loop
release first
after loop
3=x
release y
release x
stop
visit first
release second
after loop
release first
after loop
3=x
release y
string(1) "x"
array(0) {
}
release x
visit first
release second
after loop
release first
after loop
3=x
A
B
key=y
A
B
release x
release y
NULL
array(0) {
}
visit first
release second
after loop
release first
after loop
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn foreach_snapshot_storage() {
    super::assert_php(
        super::shared::CONTROL_FLOW_FOREACH_SNAPSHOT_STORAGE,
        b"0/first/0=1\n0/first/2=3\n0/8/x=x\n0/8/y=4\n1/first/3=0\n1/8/0=x\n2/first/3=0\n2/first/4=2\n2/8/0=x\n2/8/1=y\ndrop x\n0 1 2 \n0=1 1=2 2=3 \n0=1 1=2 2=3 \narray(3) {\n  [0]=>\n  array(2) {\n    [0]=>\n    int(1)\n    [1]=>\n    int(5)\n  }\n  [1]=>\n  array(2) {\n    [0]=>\n    int(2)\n    [1]=>\n    int(5)\n  }\n  [2]=>\n  array(2) {\n    [0]=>\n    int(3)\n    [1]=>\n    int(5)\n  }\n}\ndrop b1\nround 1\ndrop a1\ndrop b2\nstop\nround 2\ndrop a2\ndrop a3\nround 3\ndrop b3\n",
        0,
    );
}

#[test]
fn goto() {
    super::assert_php(
        r#"<?php
for ($i = 0; $i < 5; $i++) {
    if ($i == 2) goto end;
    echo $i;
}
end:
echo "done\n";
"#,
        b"01done\n",
        0,
    );
}

#[test]
fn goto_backward() {
    super::assert_php(
        r#"<?php
$a = 1;
start:
echo $a;
$a++;
if ($a < 4) goto start;
echo "\n";
"#,
        b"123\n",
        0,
    );
}

#[test]
fn goto_into_finally() {
    super::assert_php(
        r#"<?php
// A goto from before the try into its finally block.
function foo() {
    goto inside;
    try {
    } finally {
        inside:
        echo "in\n";
    }
}
foo();
"#,
        b"\nFatal error: jump into a finally block is disallowed in /case.php on line 4\nStack trace:\n#0 {main}\n",
        255,
    );
}

#[test]
fn goto_into_loop() {
    super::assert_php(
        r#"<?php
// 'goto' into loop or switch statement is disallowed (resolve_goto_label).
goto inside;
while (true) {
    inside:
    echo "x\n";
}
"#,
        r#"
Fatal error: 'goto' into loop or switch statement is disallowed in /case.php on line 3
Stack trace:
#0 {main}
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn goto_into_other_finally() {
    super::assert_php(
        r#"<?php
// A goto from one finally block into another try's finally block.
function foo() {
    try {
    } finally {
        goto b;
    }
    try {
    } finally {
        b:
        echo "b\n";
    }
}
foo();
"#,
        r#"
Fatal error: jump out of a finally block is disallowed in /case.php on line 6
Stack trace:
#0 {main}
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn goto_into_own_finally() {
    super::assert_php(
        r#"<?php
// A goto from inside the try (not the finally) into the same finally.
function foo() {
    try {
        goto fin;
    } finally {
        fin:
        echo "own finally\n";
    }
}
foo();
"#,
        b"\nFatal error: jump into a finally block is disallowed in /case.php on line 5\nStack trace:\n#0 {main}\n",
        255,
    );
}

#[test]
fn goto_into_sibling_loop() {
    super::assert_php(
        r#"<?php
// A goto between sibling loops is a jump into a loop even though both are at
// the same depth: only the brk_cont parent chain decides.
while (true) {
    goto x;
}
while (true) {
    x:
    echo "x\n";
}
"#,
        r#"
Fatal error: 'goto' into loop or switch statement is disallowed in /case.php on line 5
Stack trace:
#0 {main}
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn goto_into_switch() {
    super::assert_php(
        r#"<?php
// The same rule for a switch, and for the sibling-loop form where the goto's
// depth and the label's depth are equal but the loops differ.
goto inside;
switch (1) {
    case 1:
        inside:
        echo "x\n";
}
"#,
        r#"
Fatal error: 'goto' into loop or switch statement is disallowed in /case.php on line 4
Stack trace:
#0 {main}
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn goto_label_before_try() {
    super::assert_php(
        r#"<?php
// `label: try { ... }` must not put the label inside the try: PHP emits a NOP
// so a goto back to the label re-runs the try instead of looping in place.
label: try {
    goto label;
} finally {
    print "success";
    return; // don't loop
}
"#,
        b"success",
        0,
    );
}

#[test]
fn goto_out_of_finally() {
    super::assert_php(
        r#"<?php
// check_finally_breakout: a goto may not leave its finally block.
function foo() {
    try {
    } finally {
        goto out;
    }
out:
    echo "reached\n";
}
foo();
"#,
        r#"
Fatal error: jump out of a finally block is disallowed in /case.php on line 6
Stack trace:
#0 {main}
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn goto_out_of_nested_finally() {
    super::assert_php(
        r#"<?php
// Leaving a finally block is a compile error at every nesting level: the
// innermost finally's range is checked first.
function foo() {
    try {
        try {
        } finally {
            goto out;
        }
    } finally {
    }
out:
    echo "reached\n";
}
foo();
"#,
        r#"
Fatal error: jump out of a finally block is disallowed in /case.php on line 8
Stack trace:
#0 {main}
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn goto_out_of_try_runs_finally() {
    super::assert_php(
        r#"<?php
// A goto out of a loop that contains a finally still runs the finally
// (resolve_goto_label keeps the FAST_CALL), then lands on the label.
function f() {
    foreach ([1, 2] as $v) {
        echo "($v)";
        try {
            goto out;
        } finally {
            echo "[F]";
        }
        out:
        echo "[x]";
    }
    echo "\n";
}
f();
"#,
        b"(1)[F][x](2)[F][x]\n",
        0,
    );
}

#[test]
fn goto_switch_cv() {
    super::assert_php(
        r#"<?php
function goto_out_of_switch_cv(int $x): string {
    switch ($x) {
        case 1:
            goto done;
        default:
            return "default";
    }
    return "unreachable";
done:
    return "ok";
}

function goto_out_of_nested_switch_and_foreach(int $x, array $items): string {
    foreach ($items as $item) {
        switch ($x) {
            case 1:
                goto out;
        }
    }
    return "none";
out:
    return "nested:" . $item;
}

var_dump(goto_out_of_switch_cv(1));
var_dump(goto_out_of_switch_cv(2));
var_dump(goto_out_of_nested_switch_and_foreach(1, ["a", "b"]));
"#,
        b"string(2) \"ok\"\nstring(7) \"default\"\nstring(8) \"nested:a\"\n",
        0,
    );
}

#[test]
fn goto_within_finally() {
    super::assert_php(
        r#"<?php
// A goto that stays inside its finally block is allowed (finally_goto_003).
function foo() {
    try {
    } finally {
        goto test;
        test:
        echo "inside\n";
    }
}
foo();
echo "okey\n";
"#,
        b"inside\nokey\n",
        0,
    );
}

#[test]
fn increment_branch() {
    super::assert_php(
        super::shared::CONTROL_FLOW_INCREMENT_BRANCH,
        r#"array(3) {
  [0]=>
  int(15)
  [1]=>
  int(6)
  [2]=>
  int(5)
}
array(3) {
  [0]=>
  int(18)
  [1]=>
  int(8)
  [2]=>
  string(1) "7"
}
array(3) {
  [0]=>
  int(15)
  [1]=>
  int(9)
  [2]=>
  float(8.5)
}
array(3) {
  [0]=>
  int(12742620)
  [1]=>
  int(100002)
  [2]=>
  int(100001)
}
array(3) {
  [0]=>
  int(3)
  [1]=>
  int(9007199254740995)
  [2]=>
  int(9007199254740994)
}
int(13)
int(42)
8
7
int(-5)
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn interpreter_dispatch() {
    super::assert_php(
        r#"<?php
function accumulate($limit) {
    $sum = 0;
    for ($i = 0; $i < $limit; ++$i) $sum += $i;
    return $sum;
}

function maskValue($value, $mask) {
    return ($value & $mask) ^ ($value | $mask);
}

$rows = [[3, 7], [11, 13]];
$sum = 0;
for ($i = 0; $i <= 4096; ++$i) {
    $row = $rows[$i & 1];
    $sum += $row[($i >> 1) & 1] + accumulate($i & 7);
}
$row[0] = 42;
var_dump($sum, $rows[0][0], $row[0]);
var_dump(maskValue(23, 5), bin2hex(maskValue("abc", "123")));
var_dump(accumulate(1.5), accumulate("4"));
for ($i = 9007199254740992; $i < 9007199254740995; ++$i) echo $i, "\n";

$limit = 10;
$alias =& $limit;
try {
    for ($i = 0; $i < $limit; ++$i) {
        if ($i === 2) $alias = 3;
    }
    echo $i, "\n";
    maskValue([], 1);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
} finally {
    echo "finally\n";
}
register_shutdown_function(function () use ($i) { echo "shutdown $i\n"; });
return 17;
echo "unreachable\n";
"#,
        r#"int(63491)
int(3)
int(42)
int(18)
string(6) "505050"
int(1)
int(6)
9007199254740992
9007199254740993
9007199254740994
3
Unsupported operand types: array & int
finally
shutdown 3
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn interpreter_foreach() {
    super::assert_php(
        r#"<?php
class TypedDestination {
    public int $number = 0;
    public int|DateTime $value = 0;
}
function put($target, $value) {
    $target->value = $value;
}
$target = new TypedDestination;
put($target, 1);
put($target, 2);
try {
    put($target, new stdClass);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

$number =& $target->number;
try {
    foreach ([1, 2, 'bad'] as $key => $number) echo "$key=$number\n";
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump($key, $target->number);
$values = [0, 1, 2, 3];
unset($values[1]);
foreach ($values as $key => $value) {
    $values[] = 10;
    echo "$key=$value\n";
}
foreach (['a' => 'abc', 2 => 'def'] as $key => $value) {
    foreach ($values as $inner) echo "$key/$inner ";
    echo strlen($value . '!'), "\n";
}
class CountElement {
    public function __destruct() { echo "drop\n"; }
}
$rows = [[new CountElement], []];
for ($i = 0; $i < 4; ++$i) echo count($rows[$i & 1]), "\n";
echo count([new CountElement]), "\n";
unset($rows);
echo "done\n";
"#,
        r#"Cannot assign stdClass to property TypedDestination::$value of type DateTime|int
0=1
1=2
Cannot assign string to reference held by property TypedDestination::$number of type int
int(1)
int(2)
0=0
2=2
3=3
a/0 a/2 a/3 a/10 a/10 a/10 4
2/0 2/2 2/3 2/10 2/10 2/10 4
1
0
1
0
drop
1
drop
done
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn match_case() {
    super::assert_php(
        r#"<?php
function classify($x) {
    return match ($x) {
        1, 2 => "small",
        3 => "three",
        "a" => "letter",
        default => "other",
    };
}
echo classify(1), " ", classify(2), " ", classify(3), " ", classify("a"), " ", classify(9), "\n";
$m = match (true) { $x = false => "no", default => "yes" };
echo $m, "\n";
"#,
        b"small small three letter other\nyes\n",
        0,
    );
}

#[test]
fn predicate_consumers() {
    super::assert_php(
        super::shared::CONTROL_FLOW_PREDICATE_CONSUMERS,
        r#"hit [true,true,false]
rhs [true,true,true]
rhs hit [true,true,false]
[false,true,false]
[false,true,false]
rhs hit [false,true,false]
[false,false,false]
[false,false,true]
hit [false,false,false]
[true,true,false]
rhs [false,true,true]
rhs hit [true,true,false]
[true,true,false]
rhs [false,true,true]
[true,true,false]
[false,true,true]
rhs [false,true,true]
rhs hit [false,true,true]
[false,true,false]
rhs [false,true,true]
rhs hit [false,true,false]
[false,true,true]
bool(true)
bool(true)
bool(true)
bool(true)
drop rhs bool(true)
drop rhs bool(true)
bool(true)
finally
Undefined variable $missing
finally
NULL
drop bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
drop bool(false)
bool(false)
bool(false)
bool(true)
bool(false)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn short_circuit_values() {
    super::assert_php(
        super::shared::CONTROL_FLOW_SHORT_CIRCUIT_VALUES,
        r#"[false,false,false,true,false,4]
[false,false,false,true,false,4]
[false,true,false,false,false,4]
[false,false,false,true,true,4]
[false,false,false,true,true,4]
[false,true,false,false,true,4]
[false,true,false,false,true,4]
[false,true,true,true,true,3]
[true,true,false,true,true,4]
[false,false,false,true,true,4]
[false,false,false,true,true,4]
[false,true,false,false,true,4]
[false,true,false,false,true,4]
[false,true,true,true,true,3]
[true,true,false,true,true,4]
[false,false,false,true,true,4]
[false,false,false,true,true,4]
[false,true,false,false,true,4]
[false,true,false,false,true,4]
[false,true,true,true,true,3]
[true,true,false,true,true,4]
[false,false,false,true,true,4]
[false,false,false,true,true,4]
[false,true,false,false,true,4]
[false,false,false,true,true,4]
[false,false,false,true,true,4]
[false,true,false,false,true,4]
[false,true,false,false,true,4]
[false,true,true,true,true,3]
[true,true,false,true,true,4]
[false,false,false,true,true,4]
[false,false,false,true,true,4]
[false,true,false,false,true,4]
[false,true,false,false,true,4]
[false,true,true,true,true,3]
[true,true,false,true,true,4]
[false,true,false,false,true,4]
[false,true,true,true,true,3]
[true,true,false,true,true,4]
unexpected NAN value was coerced to bool
unexpected NAN value was coerced to bool
unexpected NAN value was coerced to bool
unexpected NAN value was coerced to bool
unexpected NAN value was coerced to bool
unexpected NAN value was coerced to bool
[false,true,false,false,true,4]
unexpected NAN value was coerced to bool
unexpected NAN value was coerced to bool
unexpected NAN value was coerced to bool
[false,true,true,true,true,3]
unexpected NAN value was coerced to bool
unexpected NAN value was coerced to bool
[true,true,false,true,true,4]
Undefined variable $missing
bool(false)
bool(false)
Undefined variable $missing
bool(false)
bool(true)
drop
effect
bool(true)
effect
drop
bool(true)
drop
bool(true)
int(3000)
[-1,true,true,false,3]
[0,false,true,true,1]
[1,false,true,true,2]
[2,false,true,true,2]
[3,true,true,true,3]
[4,false,true,false,1]
[7,true,true,false,3]
[-9223372036854775808,false,true,true,1]
[9223372036854775807,true,true,false,3]
7
6
5
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn switch() {
    super::assert_php(
        r#"<?php
$x = 2;
switch ($x) {
    case 1: echo "one\n";
    case 2: echo "two\n";
    case 3: echo "three\n"; break;
    case 4: echo "four\n";
    default: echo "def\n";
}
switch (9) { default: echo "D\n"; break; case 1: echo "one\n"; }
$y = "a";
switch ($y) { case "a": echo "ay\n"; break; default: echo "no\n"; }
for ($i = 0; $i < 5; $i++) { if ($i == 2) continue; if ($i == 4) break; echo "$i\n"; }
$n = 0;
while (true) { $n++; if ($n >= 3) break; }
echo "n=$n\n";
"#,
        b"two\nthree\nD\nay\n0\n1\n3\nn=3\n",
        0,
    );
}

#[test]
fn switch_semicolon_case() {
    super::assert_php(
        r#"<?php
// `case X;` / `default;` (ALT_CASE_SYNTAX) raise an E_DEPRECATED at
// compile time, reported on the line of the case keyword.
switch (1) {
    case 1;
        echo "a\n";
        break;
    default;
        echo "b\n";
}
switch (2):
    case 1;
        echo "c\n";
        break;
    case 2:
        echo "d\n";
        break;
    default;
        echo "e\n";
endswitch;
// plain colons stay silent
switch (3) {
    case 3:
        echo "f\n";
}
"#,
        r#"
Deprecated: Case statements followed by a semicolon (;) are deprecated, use a colon (:) instead in /case.php on line 5

Deprecated: Case statements followed by a semicolon (;) are deprecated, use a colon (:) instead in /case.php on line 8

Deprecated: Case statements followed by a semicolon (;) are deprecated, use a colon (:) instead in /case.php on line 12

Deprecated: Case statements followed by a semicolon (;) are deprecated, use a colon (:) instead in /case.php on line 18
a
d
f
"#.as_bytes(),
        0,
    );
}

#[test]
fn void_cast_for() {
    super::assert_php(
        r#"<?php
// GH-18301: (void) is allowed as a for-loop expr, and it must still evaluate
// its operand (it is not a no-op) in all three expression lists.
$count = 0;
function bump() {
    global $count;
    $count++;
    return $count;
}
for ($count = 0, (void)bump(), bump(); (void)bump(), $count < 30; bump(), $count++, (void)bump()) {
    echo $count, "\n";
}
echo "end ", $count, "\n";
"#,
        b"3\n7\n11\n15\n19\n23\n27\nend 31\n",
        0,
    );
}
