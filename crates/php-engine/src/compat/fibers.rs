#[test]
fn destructor_suspended_cycle() {
    super::assert_php(
        r#"<?php
// Fibers in destructors 005: a destructor that suspends abandons its fiber.
// The collector still runs the remaining destructors (in root order), and at
// shutdown the fiber destructor object's own `finally` runs.
register_shutdown_function(function () {
    printf("Shutdown\n");
});

class Cycle
{
    public $self;

    public function __construct(public int $id)
    {
        $this->self = $this;
    }

    public function __destruct()
    {
        printf("%d: Start destruct\n", $this->id);
        try {
            if ($this->id === 0) {
                // collected by GC: the suspending fiber is unreachable
                Fiber::suspend(new stdClass());
            } elseif ($this->id === 1) {
                // destroyed at shutdown: the fiber survives until then
                global $f2;
                $f2 = Fiber::getCurrent();
                Fiber::suspend(new stdClass());
            }
        } finally {
            printf("%d: End destruct\n", $this->id);
        }
    }
}

$refs = [];
$f = new Fiber(function () use (&$refs) {
    $refs[] = WeakReference::create(new Cycle(0));
    $refs[] = WeakReference::create(new Cycle(1));
    $refs[] = WeakReference::create(new Cycle(2));
    gc_collect_cycles();
});

$f->start();

gc_collect_cycles();

foreach ($refs as $id => $ref) {
    printf("%d: %s\n", $id, $ref->get() ? 'Live' : 'Collected');
}
"#,
        r#"2: Start destruct
2: End destruct
0: Start destruct
0: End destruct
1: Start destruct
0: Collected
1: Live
2: Collected
Shutdown
1: End destruct
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn exception_suspended_native_callback() {
    super::assert_php(
        r#"<?php
// An uncaught exception still closes fibres through their PHP finally blocks.
$fiber = new Fiber(function () {
    $values = [1];
    array_walk($values, function () {
        try {
            Fiber::suspend();
        } finally {
            echo "finally\n";
        }
    });
});
$fiber->start();
undefined_suspended_callback_test();
"#,
        r#"
Fatal error: Uncaught Error: Call to undefined function undefined_suspended_callback_test() in /case.php:14
Stack trace:
#0 {main}
  thrown in /case.php on line 14
finally
"#.as_bytes(),
        255,
    );
}

#[test]
fn fatal_suspended_native_callback() {
    super::assert_php(
        r#"<?php
// A fatal ends a suspended callback's native stack without running PHP finally.
$fiber = new Fiber(function () {
    $values = [1];
    array_walk($values, function () {
        try {
            Fiber::suspend();
        } finally {
            echo "finally\n";
        }
    });
});
$fiber->start();
trigger_error('stop', E_USER_ERROR);
"#,
        r#"
Deprecated: Passing E_USER_ERROR to trigger_error() is deprecated since 8.4, throw an exception or call exit with a string message instead in /case.php on line 14

Fatal error: stop in /case.php on line 14
Stack trace:
#0 /case.php(14): trigger_error('stop', 256)
#1 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn gc_destructor_fiber() {
    super::assert_php(
        r#"<?php
// gc_call_destructors_in_fiber: while a fiber is active, the collector runs
// destructors on its own fiber, so a destructor may suspend. A destructor that
// suspends abandons that fiber; the remaining destructors still run on a new
// one, in root-buffer order.
class Cycle
{
    public static int $n = 0;
    public $self;

    public function __construct()
    {
        $this->self = $this;
    }

    public function __destruct()
    {
        $id = self::$n++;
        echo "$id: start\n";
        if ($id === 0) {
            global $f2;
            $f2 = Fiber::getCurrent();
            Fiber::suspend();
        }
        echo "$id: end\n";
    }
}

$f = new Fiber(function () {
    global $f2;
    new Cycle();
    new Cycle();
    new Cycle();
    gc_collect_cycles();
    $f2->resume();
});

$f->start();
"#,
        b"0: start\n1: start\n1: end\n2: start\n2: end\n0: end\n",
        0,
    );
}

#[test]
fn gc_suspended_frames() {
    super::assert_php(
        r#"<?php
// A fiber suspended in Fiber::suspend() keeps its frames alive, so objects
// only reachable from them are collected with the fiber (GH-9735). The
// destructor runs at the gc_collect_cycles() that frees the fiber, not later.
class C
{
    public function __destruct()
    {
        echo __METHOD__, "\n";
    }
}

$fiber = new Fiber(function () {
    $c = new C();
    $self = Fiber::getCurrent();
    Fiber::suspend();
});

echo "1\n";
$fiber->start();
gc_collect_cycles();
echo "2\n";
$fiber = null;
gc_collect_cycles();
echo "3\n";
"#,
        b"1\n2\nC::__destruct\n3\n",
        0,
    );
}

#[test]
fn nested_return_destructor() {
    super::assert_php(
        r#"<?php
// Destructors run nested calls of their own while the outer result is live.
class LocalDrop {
    function __construct(public $name, private $fail = false) {}
    function __destruct() {
        echo "drop ", $this->name, "\n";
        if ($this->fail) throw new Exception("interrupted");
    }
}
function withLocal($n) {
    $owner = new LocalDrop("map$n");
    return 2*$n;
}
var_dump(array_map('withLocal', [2, 3]));
foreach ([false, true] as $pause) {
    $fiber = new Fiber(function () use ($pause) {
        $local = new LocalDrop("fiber");
        if ($pause) Fiber::suspend("pause");
        return $pause;
    });
    var_dump($fiber->start());
    if ($pause) $fiber->resume();
    var_dump($fiber->getReturn());
}

// A failed return stays owned by the fiber until the fiber is released.
$fiber = new Fiber(function () {
    $local = new LocalDrop("throws", true);
    return new LocalDrop("result");
});
try { $fiber->start(); } catch (Exception $e) { echo $e->getMessage(), "\n"; }
try { var_dump($fiber->getReturn()); } catch (FiberError $e) { echo $e->getMessage(), "\n"; }
echo "unset\n";
unset($fiber);
echo "done\n";

class CloseCall {
    public function __invoke() { return new LocalDrop('callable-result'); }
    function __destruct() { throw new Exception('release callback'); }
}
$fiber = new Fiber(new CloseCall);
try { $fiber->start(); } catch (Exception $e) { echo $e->getMessage(), "\n"; }
echo "unset callback\n";
unset($fiber);
echo "released\n";

// The pending return must survive a switch and an unrelated callback.
class PauseOnDrop {
    function __destruct() { echo Fiber::suspend('pause on return'), "\n"; }
}
$fiber = new Fiber(function () {
    $pause = new PauseOnDrop;
    return new LocalDrop('suspended');
});
var_dump($fiber->start());
var_dump(array_map('withLocal', [5]));
$fiber->resume('resume');
echo $fiber->getReturn()->name, "\n";
unset($fiber);
"#,
        r#"drop map2
drop map3
array(2) {
  [0]=>
  int(4)
  [1]=>
  int(6)
}
drop fiber
NULL
bool(false)
string(5) "pause"
drop fiber
bool(true)
drop throws
interrupted
Cannot get fiber return value: The fiber threw an exception
unset
drop result
done
release callback
unset callback
drop callable-result
released
string(15) "pause on return"
drop map5
array(1) {
  [0]=>
  int(10)
}
resume
suspended
drop suspended
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn recursive_caching_unwind() {
    super::assert_php(
        r#"<?php
class SuspendingChildren extends RecursiveArrayIterator {
    public function getChildren(): ?RecursiveArrayIterator {
        try {
            Fiber::suspend();
        } finally {
            echo "cache finally\n";
        }
    }
}

$fiber = new Fiber(function () {
    $it = new RecursiveCachingIterator(
        new SuspendingChildren([[1], [2]]),
        CachingIterator::CATCH_GET_CHILD
    );
    foreach ($it as $_) {}
    echo "unreachable\n";
});
$fiber->start();
unset($fiber);
echo "cache done\n";

class ThrowingChildren extends RecursiveArrayIterator {
    public function getChildren(): ?RecursiveArrayIterator {
        echo "ordinary exception\n";
        throw new RuntimeException('expected');
    }
}
$input = new ThrowingChildren([[1], [2]]);
foreach (new RecursiveIteratorIterator($input, RecursiveIteratorIterator::LEAVES_ONLY, RecursiveIteratorIterator::CATCH_GET_CHILD) as $_) {}
$input = new ThrowingChildren([[1], [2]]);
foreach (new RecursiveCachingIterator($input, CachingIterator::CATCH_GET_CHILD) as $_) {}
echo "continued\n";
"#,
        r#"cache finally
cache done
ordinary exception
ordinary exception
ordinary exception
ordinary exception
continued
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn switch_blocked_in_tick() {
    super::assert_php(
        r#"<?php
// A tick function may not switch fibers (TICKS calls
// fiber_switch_block, vm_def.h:8037), so Fiber::suspend() from one
// raises FiberError.
declare(ticks=1);

register_tick_function(function (): void {
    if (Fiber::getCurrent() !== null) {
        Fiber::suspend();
    }
});

$fiber = new Fiber(function (): void {
    echo "1\n";
    echo "2\n";
});

$fiber->start();
"#,
        r#"1

Fatal error: Uncaught FiberError: Cannot switch fibers in current execution context in /case.php:9
Stack trace:
#0 /case.php(9): Fiber::suspend()
#1 /case.php(14): {closure:/case.php:7}()
#2 [internal function]: {closure:/case.php:13}()
#3 /case.php(18): Fiber->start()
#4 {main}
  thrown in /case.php on line 9
"#
        .as_bytes(),
        255,
    );
}
