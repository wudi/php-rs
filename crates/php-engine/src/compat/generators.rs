#[test]
fn delegated_call_boundaries() {
    super::assert_php(
        super::shared::GENERATORS_DELEGATED_CALL_BOUNDARIES,
        r#"0 first
1 inspectDelegation/delegatedValues/delegateValues
1 1
2 again
string(4) "sent"
2 inspectDelegation/delegatedValues/delegateValues
4 stop
leaf cleanup
cleanup 0
string(8) "complete"
0 first
1 inspectDelegation/delegatedValues/delegateValues/delegateValues/delegateValues/delegateValues/delegateValues
1 1
2 again
string(4) "sent"
2 inspectDelegation/delegatedValues/delegateValues/delegateValues/delegateValues/delegateValues/delegateValues
4 stop
leaf cleanup
cleanup 0
cleanup 1
cleanup 2
cleanup 3
cleanup 4
string(8) "complete"
0 first
1 inspectDelegation/delegatedValues/delegateValues/delegateValues/delegateValues/delegateValues/delegateValues/delegateValues/delegateValues/delegateValues/delegateValues/delegateValues/delegateValues/delegateValues
1 1
2 again
string(4) "sent"
2 inspectDelegation/delegatedValues/delegateValues/delegateValues/delegateValues/delegateValues/delegateValues/delegateValues/delegateValues/delegateValues/delegateValues/delegateValues/delegateValues/delegateValues
4 stop
leaf cleanup
cleanup 0
cleanup 1
cleanup 2
cleanup 3
cleanup 4
cleanup 5
cleanup 6
cleanup 7
cleanup 8
cleanup 9
cleanup 10
cleanup 11
string(8) "complete"
1 inspectDelegation/delegatedValues/delegateValues/next
int(1)
string(8) "injected"
leaf cleanup
cleanup 21
cleanup 20
string(8) "complete"
string(8) "complete"
"#.as_bytes(),
        0,
    );
}

#[test]
fn delegated_observers() {
    super::assert_php(
        super::shared::GENERATORS_DELEGATED_OBSERVERS,
        r#"trace:leaf-0
trace:leaf-1
throw-valid:0
shared:leaf-0:leaf-0
shared-valid:1:1
fiber:pause
send:x,leaf-finally,relay-throw:boom,relay-throw:boom,relay-throw:boom,relay-throw:boom,caught:boom,send:A,leaf-finally
fiber:leaf-0,destructor,fiber-dropped
"#.as_bytes(),
        0,
    );
}

#[test]
fn indirect_delegation_cycle() {
    super::assert_php(
        super::shared::GENERATORS_INDIRECT_DELEGATION_CYCLE,
        r#"string(1) "a"
string(1) "b"
string(1) "c"
Impossible to yield from the Generator being currently run
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn iterator_fetch_reentry() {
    super::assert_php(
        super::shared::GENERATORS_ITERATOR_FETCH_REENTRY,
        b"0 item-0-10\n1 item-1-11\n2 item-2-12\ndone\n",
        0,
    );
}

#[test]
fn lazy_caller_chain() {
    super::assert_php(
        super::shared::GENERATORS_LAZY_CALLER_CHAIN,
        r#"5
10
2 1
4
args [5]
trace leaf,ladder,next
send
exit 0
done
5
10
5 1
4
args [5]
trace leaf,ladder,ladder,ladder,ladder,next
send
exit 0
exit 1
exit 2
exit 3
done
5
10
17 1
4
args [5]
trace leaf,ladder,ladder,ladder,ladder,ladder,ladder,ladder,ladder,ladder,ladder,ladder,ladder,ladder,ladder,ladder,ladder,next
send
exit 0
exit 1
exit 2
exit 3
exit 4
exit 5
exit 6
exit 7
exit 8
exit 9
exit 10
exit 11
exit 12
exit 13
exit 14
exit 15
done
"#.as_bytes(),
        0,
    );
}

#[test]
fn mixed_yield_resume() {
    super::assert_php(
        super::shared::GENERATORS_MIXED_YIELD_RESUME,
        r#"string(4) "expr"
int(1)
int(1)
string(4) "expr"
string(7) "literal"
string(1) ":"
string(1) ":"
string(7) "literal"
string(5) "local"
int(0)
int(0)
string(5) "local"
string(4) "expr"
int(2)
int(2)
string(4) "expr"
string(7) "literal"
string(1) ":"
string(1) ":"
string(7) "literal"
string(5) "local"
int(1)
int(1)
string(5) "local"
string(4) "expr"
int(3)
int(3)
string(4) "expr"
string(7) "literal"
string(1) ":"
string(1) ":"
string(7) "literal"
string(5) "local"
int(2)
int(2)
string(5) "local"
closed
string(3) "end"
string(3) "end"
string(4) "expr"
int(1)
int(1)
string(4) "expr"
string(7) "literal"
string(1) ":"
string(1) ":"
string(7) "literal"
string(8) "injected"
string(4) "tail"
string(4) "done"
string(4) "done"
string(4) "tail"
closed
string(6) "caught"
string(6) "caught"
string(4) "expr"
int(1)
int(1)
string(4) "expr"
string(7) "literal"
string(1) ":"
string(1) ":"
string(7) "literal"
string(5) "local"
int(0)
int(0)
string(5) "local"
string(4) "expr"
int(2)
int(2)
string(4) "expr"
string(1) ":"
string(5) "local"
int(1)
int(1)
string(5) "local"
string(4) "expr"
int(3)
int(3)
string(4) "expr"
string(7) "literal"
string(1) ":"
string(1) ":"
string(7) "literal"
string(5) "local"
int(2)
int(2)
string(5) "local"
closed
string(3) "end"
string(3) "end"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn parked_foreach() {
    super::assert_php(
        super::shared::GENERATORS_PARKED_FOREACH,
        r#"int(2)
string(1) "a"
int(2)
string(1) "a"
string(3) "key"
string(1) "b"
string(3) "key"
string(1) "b"
int(21)
int(3)
int(21)
int(3)
int(8)
int(42)
int(8)
int(42)
string(3) "obj"
object(stdClass)#1 (1) {
  ["x"]=>
  int(1)
}
string(3) "obj"
object(stdClass)#1 (1) {
  ["x"]=>
  int(1)
}
string(4) "list"
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
string(4) "list"
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
string(3) "end"
NULL
string(3) "end"
NULL
int(4)
bool(false)
int(4)
bool(false)
int(22)
string(4) "tail"
int(22)
string(4) "tail"
closed
array(2) {
  [0]=>
  int(4)
  [1]=>
  bool(false)
}
int(0)
int(10)
int(1)
int(20)
int(2)
int(30)
int(40)
Cannot rewind a generator that was already run
int(4)
int(50)
int(5)
int(60)
int(60)
int(60)
int 1
int 2
int 3
int(3)
int(3)
string(4) "oops"
int(4)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn parked_integer_add() {
    super::assert_php(
        super::shared::GENERATORS_PARKED_INTEGER_ADD,
        r#"string(2) "i1"
int(1)
string(3) "i+1"
int(2)
string(3) "i+2"
int(3)
string(21) "RuntimeException:boom"
string(8) "caught:1"
string(8) "caught:1"
array(2) {
  [0]=>
  int(1)
  [1]=>
  string(6) "closed"
}
int(9223372036854775807)
float(9.223372036854776E+18)
int(7)
NULL
NULL
string(8) "observed"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn parked_resume() {
    super::assert_php(
        super::shared::GENERATORS_PARKED_RESUME,
        r#"int(0)
string(5) "first"
int(4)
int(12)
string(5) "local"
int(5)
string(5) "label"
string(5) "third"
int(6)
int(13)
string(4) "send"
int(7)
string(8) "received"
int(14)
string(8) "received"
int(10)
string(5) "array"
string(3) "key"
int(42)
int(17)
bool(false)
int(15)
string(5) "after"
leaf done
int(71)
string(8) "injected"
leaf done
int(72)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn parked_scalar_prefix() {
    super::assert_php(
        super::shared::GENERATORS_PARKED_SCALAR_PREFIX,
        r#"4
8
2 12 7
24 prefix_trace,scalar_steps,prefix_parent,prefix_parent,next
3 24 7
-1 prefix_trace,__destruct,scalar_steps,prefix_parent,prefix_parent,next
4 25 10
5 1 10
bool(true)
6 26 10
leaf 26
parent
parent
[26,10,"end"]
4
8
leaf 4
-1 prefix_trace,__destruct,prefix_parent,prefix_parent,throw
parent
parent
stop
4
8
parent
parent
leaf 4
-1 prefix_trace,__destruct
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn resume_running_delegate() {
    super::assert_php(
        r#"<?php
// php-src GH-19306: a generator suspended inside a fiber is still CURRENTLY_RUNNING,
// so resuming the delegating generator reports the error instead of stepping
// into the aborted delegate.
class It implements IteratorAggregate
{
    public function getIterator(): Generator
    {
        yield "";
        Fiber::suspend();
    }
}
function g()
{
    yield from new It();
}
$a = g();
$fiber = new Fiber(function () use ($a) {
    echo "Fiber start\n";
    $a->next();
    echo "Fiber return\n";
});
$fiber->start();
echo "Fiber suspended\n";
try {
    $a->next();
} catch (Throwable $t) {
    echo $t->getMessage(), "\n";
}
echo "Destroying fiber\n";
$fiber = null;
echo "Shutdown\n";
"#,
        b"Fiber start\nFiber suspended\nCannot resume an already running generator\nDestroying fiber\nShutdown\n",
        0,
    );
}

#[test]
fn shared_parked_chain() {
    super::assert_php(
        super::shared::GENERATORS_SHARED_PARKED_CHAIN,
        r#"string(1) "a"
string(1) "a"
int(0)
string(1) "a"
string(1) "a"
int(1)
string(1) "b"
string(1) "b"
int(2)
string(1) "c"
string(1) "c"
string(1) "d"
int(4)
string(1) "e"
string(1) "e"
int(5)
string(1) "f"
string(1) "f"
string(5) "break"
finally
string(6) "parent"
string(6) "caught"
string(5) "break"
string(4) "done"
string(6) "caught"
finally
NULL
int(1)
string(6) "caught"
int(1)
string(6) "caught"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn yield_by_ref_nullsafe() {
    super::assert_php(
        r#"<?php
// compile_yield: a by-ref generator cannot yield a nullsafe chain.
function &test($object) {
    yield $object->y?->y;
}
"#,
        r#"
Fatal error: Cannot take reference of a nullsafe chain in /case.php on line 4
Stack trace:
#0 {main}
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn yield_from_exit_bailout() {
    super::assert_php(
        r#"<?php
// php-src GH-9916 006: exit() inside a `yield from` delegate bails out of the
// request; the delegating parent never inspects the aborted delegate, so no
// ClosedGeneratorException is raised.
$gen = (function () {
    $x = new stdClass;
    yield from (function () {
        $x = new stdClass;
        print "Before suspend\n";
        Fiber::suspend();
        print "After suspend\n";
        yield;
    })();
    yield from (function () {
        $x = new stdClass;
        print "Before exit\n";
        exit;
        print "Not executed\n";
        yield;
    })();
    yield;
})();
$fiber = new Fiber(function () use ($gen, &$fiber) {
    $gen->current();
    print "Fiber return\n";
});
$fiber->start();
$fiber->resume();
$gen->next();
$gen->current();
"#,
        b"Before suspend\nAfter suspend\nFiber return\nBefore exit\n",
        0,
    );
}

#[test]
fn yield_from_shared_delegate() {
    super::assert_php(
        r#"<?php
// Two generators delegating to the same generator: once it returns, the
// delegating generator becomes the current element and keeps showing the
// delegate's last value (`generator_update_current` copies it), while the
// `yield from` result receives the delegate's return value.
function gen($a = 0)
{
    yield 1 + $a;
    if ($a < 1) {
        echo "G0: before yf\n";
        var_dump(yield from gen($a + 1));
        echo "G0: after yf\n";
    }
    yield 3 + $a;
    echo "G0 end\n";
    return 5 + $a;
}

function bar($gen)
{
    echo "bar before yf\n";
    var_dump(yield from $gen);
    echo "bar after yf\n";
}

$gen = gen();
$gens[] = bar($gen);
$gens[] = bar($gen);
$i = 0;
do {
    $i++;
    echo "== iter $i\n";
    foreach ($gens as $n => $g) {
        echo "g$n current: ";
        var_dump($g->current());
        echo "g$n next\n";
        $g->next();
    }
} while ($gens[0]->valid());
echo "== final\n";
var_dump($gens[1]->valid());
"#,
        r#"== iter 1
g0 current: bar before yf
int(1)
g0 next
G0: before yf
g1 current: bar before yf
int(2)
g1 next
== iter 2
g0 current: int(4)
g0 next
G0 end
int(6)
G0: after yf
g1 current: int(3)
g1 next
G0 end
int(5)
bar after yf
== iter 3
g0 current: int(3)
g0 next
int(5)
bar after yf
g1 current: NULL
g1 next
== final
bool(false)
"#
        .as_bytes(),
        0,
    );
}
