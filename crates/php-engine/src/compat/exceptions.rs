#[test]
fn builtin_frames() {
    super::assert_php(
        r#"<?php
// usort callback throw: trace shows usort frame too
function cmp($a, $b) { throw new Exception("cmp"); }
try { $arr = [3, 1, 2]; usort($arr, 'cmp'); } catch (Exception $e) {
    echo $e->getTraceAsString(), "\n";
}
// preg_replace_callback
function cb($m) { throw new Exception("pc"); }
try { preg_replace_callback('/a/', 'cb', "aaa"); } catch (Exception $e) {
    echo $e->getTraceAsString(), "\n";
}

// array_map callback throw: internal frame + builtin frame
function dbl($x) { throw new Exception("in callback"); }
try { array_map('dbl', [1]); } catch (Exception $e) {
    echo $e->getTraceAsString(), "\n";
}
"#,
        r#"#0 [internal function]: cmp(3, 1)
#1 /case.php(4): usort(Array, 'cmp')
#2 {main}
#0 [internal function]: cb(Array)
#1 /case.php(9): preg_replace_callback('/a/', 'cb', 'aaa')
#2 {main}
#0 [internal function]: dbl(1)
#1 /case.php(15): array_map('dbl', Array)
#2 {main}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn construct_property_hooks() {
    super::assert_php(
        r#"<?php
// Exception::__construct writes through property hooks
// (update_property_num_checked); a hook that throws leaves the fields
// already written and aborts the rest.
class MyException extends Exception {
    private bool $modified = false;

    protected $code {
        set($value) {
            if ($this->modified) {
                throw new Exception();
            } else {
                $this->modified = true;
                $this->code = $value;
            }
        }
    }
}

$e = new MyException("foo", 1, new Exception());

try {
    $e->__construct("bar", 2, null);
} catch (Exception) {
}

var_dump($e->getMessage());
var_dump($e->getCode());
var_dump($e->getPrevious()::class);
"#,
        b"string(3) \"bar\"\nint(1)\nstring(9) \"Exception\"\n",
        0,
    );
}

#[test]
fn deep_trace() {
    super::assert_php(
        r#"<?php
// uncaught exception: full stack trace with args
function inner($a, $b) { throw new RuntimeException("deep"); }
function middle($x) { inner($x, ["k" => 1]); }
function outer() { middle(5); }
outer();
"#,
        r#"
Fatal error: Uncaught RuntimeException: deep in /case.php:3
Stack trace:
#0 /case.php(4): inner(5, Array)
#1 /case.php(5): middle(5)
#2 /case.php(6): outer()
#3 {main}
  thrown in /case.php on line 3
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn finally_chain_cycle() {
    super::assert_php(
        r#"<?php
// exception_set_previous: a finally block that rethrows the in-flight
// exception must not close the chain into a cycle (bug70944).
try {
    $e = new Exception("Foo");
    try {
        throw new Exception("Bar", 0, $e);
    } finally {
        throw $e;
    }
} catch (Exception $e) {
    echo $e->getMessage(), " prev=", var_export($e->getPrevious(), true), "\n";
}

try {
    $e = new Exception("Foo");
    try {
        throw new Exception("Bar", 0, $e);
    } finally {
        throw new Exception("Dummy", 0, $e);
    }
} catch (Exception $e) {
    $c = $e;
    while ($c) {
        echo $c->getMessage(), " ";
        $c = $c->getPrevious();
    }
    echo "\n";
}
"#,
        b"Foo prev=NULL\nDummy Foo \n",
        0,
    );
}

#[test]
fn finally_return_loop_free() {
    super::assert_php(
        r#"<?php
// HANDLE_EXCEPTION moves a throwing loop-var free to the loop's own
// FE_FREE, so a finally that already ran does not run again (try_finally_012).
class A {
    public $x = 1;
    function __destruct() {
        throw new Exception("from dtor");
    }
}
function foo() {
    foreach (new A() as $a) {
        try {
            return $a;
        } catch (Exception $e) {
            echo "exception in foo\n";
        } finally {
            echo "finally\n";
        }
    }
}
try {
    foo();
} catch (Exception $e) {
    echo "exception in main\n";
}
"#,
        b"finally\nexception in main\n",
        0,
    );
}

#[test]
fn handler_installs_handler() {
    super::assert_php(
        r#"<?php
// user_exception_handler: the running handler is unset for the call, so
// one the handler installs itself survives (GH-13446) and an exception the
// handler throws goes to it (GH-10695).
set_exception_handler(function (\Throwable $exception) {
    echo 'Caught: ' . $exception->getMessage() . "\n";
    set_exception_handler(function (\Throwable $exception) {
        echo 'Caught: ' . $exception->getMessage() . "\n";
    });
    throw new \Exception('exception handler');
});

throw new \Exception('main');
"#,
        b"Caught: main\nCaught: exception handler\n",
        0,
    );
}

#[test]
fn ignore_args_ini() {
    super::assert_php(
        r#"<?php
// default_exception_new honors the setting for omitting trace arguments.
$f = function ($secret, $other) {
    throw new Exception();
};
try {
    $f("hunter2", "x");
} catch (Exception $e) {
    echo $e->getTraceAsString(), "\n";
}
ini_set("zend.exception_ignore_args", 1);
try {
    $f("hunter2", "x");
} catch (Exception $e) {
    echo $e->getTraceAsString(), "\n";
}
"#,
        r#"#0 /case.php(7): {closure:/case.php:3}('hunter2', 'x')
#1 {main}
#0 /case.php(13): {closure:/case.php:3}()
#1 {main}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn owned_trace_prefix() {
    super::assert_php(
        super::shared::EXCEPTIONS_OWNED_TRACE_PREFIX,
        r#"0:snapshot_trace_leaf,snapshot_trace_middle,snapshot_trace_outer:SensitiveParameterValue
printed:3
1:snapshot_trace_leaf:SensitiveParameterValue
printed:1
2:snapshot_trace_leaf,snapshot_trace_middle:SensitiveParameterValue
printed:2
3:snapshot_trace_leaf,snapshot_trace_middle,snapshot_trace_outer:SensitiveParameterValue
printed:3
9:snapshot_trace_leaf,snapshot_trace_middle,snapshot_trace_outer:SensitiveParameterValue
printed:3
"#
        .as_bytes(),
        0,
    );
}
