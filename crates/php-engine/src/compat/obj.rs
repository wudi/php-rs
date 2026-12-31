#[test]
fn dtor_return_value() {
    super::assert_php(
        r#"<?php
// A nested call that throws while its frame is freed never hands its return
// value to the caller, so its destructor runs before the exception is caught.
class Value {
    public function __destruct() { echo "Value::__destruct\n"; }
}
class ThrowOnFree {
    public function __destruct() { throw new Exception("freeing"); }
}
class Container {
    public $hooked {
        get {
            $local = new ThrowOnFree();
            return new Value();
        }
    }
}
echo "hook: ";
try {
    $c = new Container;
    $x = $c->hooked;
} catch (Throwable $e) {
    echo $e->getMessage(), "\n";
}
function f() {
    $local = new ThrowOnFree();
    return new Value();
}
echo "direct: ";
try {
    f();
} catch (Throwable $e) {
    echo $e->getMessage(), "\n";
}
echo "done\n";
"#,
        b"hook: Value::__destruct\nfreeing\ndirect: Value::__destruct\nfreeing\ndone\n",
        0,
    );
}

#[test]
fn foreach_by_ref_this() {
    super::assert_php(
        r#"<?php
// `foreach ($this as $k => &$v)` is legal ($this is a read of the object),
// while `$this` as the *value* stays a compile error ("Cannot re-assign $this").
class C {
    public $a = 1;
    public $b = 2;
    function m() {
        foreach ($this as $k => &$v) {
            $v = "changed.$k";
        }
        foreach ($this as $k => $v) {
            echo "$k=$v\n";
        }
        $x = &$this;
        echo $x === $this ? "same\n" : "diff\n";
    }
}
(new C)->m();

// the object's live property table is iterated: properties added by the body
// are visited too
#[AllowDynamicProperties]
class D {
    public $a = 1;
}
$o = new D;
$n = 0;
foreach ($o as &$v) {
    $o->{"p$n"} = "added$n";
    if (++$n > 3) {
        break;
    }
}
var_dump($o);"#,
        r#"a=changed.a
b=changed.a
same
object(D)#1 (5) {
  ["a"]=>
  int(1)
  ["p0"]=>
  string(6) "added0"
  ["p1"]=>
  string(6) "added1"
  ["p2"]=>
  &string(6) "added2"
  ["p3"]=>
  string(6) "added3"
}
"#
        .as_bytes(),
        0,
    );
}
