#[test]
fn gc_during_realize() {
    super::assert_php(
        r#"<?php
// A GC collection triggered inside realize() must not keep the transient
// ReflectionProperty receiver alive as a root, or the object is still marked
// as lazy when the collect-then-reset destructor runs.
class C {
    public $a;
}

class D {
    public $self;
    public function __construct() {
        $this->self = $this;
    }
    public function __destruct() {
        global $obj, $reflector;
        $reflector->resetAsLazyGhost($obj, function () {});
    }
}

new D();

$reflector = new ReflectionClass(C::class);

for ($i = 0; $i < 10000; $i++) {
    $obj = $reflector->newLazyGhost(function ($obj) {});

    // Add to roots
    $obj2 = $obj;
    unset($obj2);

    // Initialize all props to mark object non-lazy. Also create a cycle.
    $reflector->getProperty('a')->setRawValueWithoutLazyInitialization($obj, $obj);
}

var_dump($obj);
"#,
        b"object(C)#10002 (1) {\n  [\"a\"]=>\n  *RECURSION*\n}\n",
        0,
    );
}

#[test]
fn reflection_is_initialized() {
    super::assert_php(
        r#"<?php

class Row {
    public string $label;
    public ?string $note = null;
}

$class = new ReflectionClass(Row::class);
$label = $class->getProperty('label');
$note = $class->getProperty('note');

foreach (['one', 'two'] as $value) {
    $row = $class->newLazyGhost(function (Row $row) use ($value) {
        $row->label = $value;
    });
    var_dump($label->isInitialized($row), $class->isUninitializedLazyObject($row), $row->label);
}

$proxy = $class->newLazyProxy(function () {
    $row = new Row();
    $row->label = 'proxy';
    return $row;
});
var_dump($note->isInitialized($proxy), $label->isInitialized($proxy), $proxy->label);

$row = $class->newLazyGhost(function () {
    echo "initialized\n";
});
$label->skipLazyInitialization($row);
var_dump($label->isInitialized($row), $class->isUninitializedLazyObject($row));
var_dump($note->isInitialized($row), $class->isUninitializedLazyObject($row));
"#,
        r#"bool(true)
bool(false)
string(3) "one"
bool(true)
bool(false)
string(3) "two"
bool(true)
bool(true)
string(5) "proxy"
bool(false)
bool(true)
initialized
bool(true)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn released_during_init() {
    super::assert_php(
        r##"<?php
// The initializer dropping the last real reference releases the object during
// initialization; the error it raises replaces whatever the initializer did.
class C {
    public $s;
    public function __destruct() {
        var_dump(__METHOD__);
    }
}

$r = new ReflectionClass(C::class);

print "# Ghost:\n";
$o = $r->newLazyGhost(function ($obj) {
    global $o;
    $o = null;
});
$p = new stdClass;
try {
    $o->s = $p;
} catch (Error $e) {
    printf("%s: %s\n", $e::class, $e->getMessage());
}

print "# Proxy:\n";
$o = $r->newLazyProxy(function ($obj) {
    global $o;
    $o = null;
    return new C();
});
$p = new stdClass;
try {
    $o->s = $p;
} catch (Error $e) {
    printf("%s: %s\n", $e::class, $e->getMessage());
}

print "# Nested error (ghost):\n";
$o = $r->newLazyGhost(function ($obj) {
    global $o;
    $o = null;
    return new stdClass;
});
$p = new stdClass;
try {
    $o->s = $p;
} catch (Error $e) {
    do {
        printf("%s: %s\n", $e::class, $e->getMessage());
    } while ($e = $e->getPrevious());
}

print "# Nested error (proxy):\n";
$o = $r->newLazyProxy(function ($obj) {
    global $o;
    $o = null;
    return new stdClass;
});
$p = new stdClass;
try {
    $o->s = $p;
} catch (Error $e) {
    do {
        printf("%s: %s\n", $e::class, $e->getMessage());
    } while ($e = $e->getPrevious());
}
"##,
        r#"# Ghost:
string(13) "C::__destruct"
Error: Lazy object was released during initialization
# Proxy:
string(13) "C::__destruct"
Error: Lazy object was released during initialization
# Nested error (ghost):
Error: Lazy object was released during initialization
TypeError: Lazy object initializer must return NULL or no value
# Nested error (proxy):
Error: Lazy object was released during initialization
TypeError: The real instance class stdClass is not compatible with the proxy class C. The proxy must be a instance of the same class as the real instance, or a sub-class with no additional properties, and no overrides of the __destructor or __clone methods.
"#.as_bytes(),
        0,
    );
}

#[test]
fn reset_dynamic_props() {
    super::assert_php(
        r#"<?php
// resetAsLazy* destroys the dynamic properties first; the destructor order
// and the handles the next allocations reuse follow from that.
class Canary {
    public function __destruct() {
        echo "Canary dtor id=", spl_object_id($this), "\n";
    }
}

#[AllowDynamicProperties]
class C {
    public $b;
    public function __construct() {
        $this->a = new Canary();
        echo "C ctor id=", spl_object_id($this), " canary=", spl_object_id($this->a), "\n";
    }
}

$reflector = new ReflectionClass(C::class);
$obj = new C();
echo "before reset id=", spl_object_id($obj), "\n";
$reflector->resetAsLazyGhost($obj, function ($obj) {
    $obj->__construct();
});
echo "after reset id=", spl_object_id($obj), "\n";
var_dump($obj->a);

$obj = new C();
$reflector->resetAsLazyProxy($obj, function ($obj) {
    return new C();
});
var_dump($obj->a);
"#,
        r#"C ctor id=2 canary=3
before reset id=2
Canary dtor id=3
after reset id=2
C ctor id=2 canary=3
object(Canary)#3 (0) {
}
C ctor id=4 canary=5
Canary dtor id=3
Canary dtor id=5
C ctor id=5 canary=3
object(Canary)#3 (0) {
}
Canary dtor id=3
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn stale_property_table() {
    super::assert_php(
        r#"<?php
// A ghost's first dynamic write during the initializer duplicates the
// property table PHP had addref'd; table views keep that snapshot while the
// declared slots keep changing.
#[AllowDynamicProperties]
class C {
    public int $b = 1;
    public function __construct() {
        $this->a = 1;
        $this->b = 3;
    }
}

$r = new ReflectionClass(C::class);
$obj = $r->newLazyGhost(function ($obj) {
    $obj->__construct();
});
var_dump($obj);
$obj->a += 1;
var_dump($obj);
echo count((array) $obj), "\n";
foreach ($obj as $k => $v) {
    echo $k, "=", var_export($v, true), "\n";
}
"#,
        r#"lazy ghost object(C)#3 (0) {
  ["b"]=>
  uninitialized(int)
}
object(C)#3 (2) {
  ["b"]=>
  int(1)
  ["a"]=>
  int(2)
}
2
b=1
a=2
"#
        .as_bytes(),
        0,
    );
}
