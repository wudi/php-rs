#[test]
fn binary_operand_order() {
    super::assert_php(
        super::shared::DESTRUCTOR_BINARY_OPERAND_ORDER,
        r#"array(6) {
  [0]=>
  string(3) "abc"
  [1]=>
  bool(false)
  [2]=>
  bool(false)
  [3]=>
  int(-1)
  [4]=>
  bool(true)
  [5]=>
  string(2) "lm"
}
string(13) "bcadefghijklm"
conversion bcadefghijkXr
conversion bcadefghijklX
pq
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn constructor_return() {
    super::assert_php(
        super::shared::DESTRUCTOR_CONSTRUCTOR_RETURN,
        r#"release object
release local
constructed
release receiver
release throw
__destruct 31
__construct 37
constructAndDrop 43
release local
result failed
release catch
__destruct 21
__construct 37
constructAndDrop 43
release local
result failed
release local
release alias
constructed
release receiver
release local
constructed
release receiver
release local
constructed
release receiver
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn dtor_on_frame_pop() {
    super::assert_php(
        r#"<?php
// RETURN drops an unused return value and then leaves the frame, freeing
// the callee's locals; a destructor queued either way runs before the caller
// continues.
class Logger
{
    public function __construct(private int $id) {}
    public function __destruct()
    {
        echo "logger ", $this->id, "\n";
    }
}

class Holder
{
    public function __construct(private Logger $l) {}
}

function ret_obj()
{
    return new Holder(new Logger(1));
}

function local_only()
{
    $l = new Logger(2);
}

echo "before\n";
ret_obj();
local_only();
echo "after\n";
"#,
        b"before\nlogger 1\nlogger 2\nafter\n",
        0,
    );
}

#[test]
fn dtor_queued_with_exception() {
    super::assert_php(
        r#"<?php
// A destructor runs synchronously at the op that frees the zval, even while an
// exception is pending; its own exception is chained onto the pending one, so
// both are reported at shutdown instead of one landing inside __toString().
class Late
{
    public function __destruct()
    {
        echo "late dtor\n";
        throw new Error("late");
    }
}

class Early
{
    public $late;
    public function __construct()
    {
        $this->late = new Late();
    }
    public function __destruct()
    {
        echo "early dtor\n";
        throw new Error("early");
    }
}

function f()
{
    $e = new Early();
    throw new Error("body");
}

try {
    f();
} catch (Throwable $e) {
    echo "caught ", $e->getMessage(), "\n";
}

$tmp = new Early();
unset($tmp);
echo "end\n";
"#,
        r#"early dtor
late dtor
caught late
early dtor
late dtor

Fatal error: Uncaught Error: early in /case.php:24
Stack trace:
#0 /case.php(41): Early->__destruct()
#1 {main}

Next Error: late in /case.php:10
Stack trace:
#0 /case.php(41): Late->__destruct()
#1 {main}
  thrown in /case.php on line 10
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn dtor_throw_trace_shapes() {
    super::assert_php(
        r#"<?php
// RETURN drops an unused return value before leaving the frame
// (vm_def.h:4524), so a destructor it triggers still sees the callee on
// the trace; during shutdown main.c:1967 has cleared the execute data, so the
// script is no longer a caller ([internal function]).
class D
{
    public static int $n = 0;
    public function __destruct()
    {
        echo "dtor ", ++self::$n, "\n";
        debug_print_backtrace();
        if (self::$n == 1) {
            throw new Error("boom1");
        }
    }
}

function mk()
{
    return new D();
}

try {
    mk();
} catch (Throwable $e) {
    echo "caught ", $e->getMessage(), "\n";
}

$d = new D();
echo "end\n";
"#,
        r#"dtor 1
#0 /case.php(21): D->__destruct()
#1 /case.php(25): mk()
caught boom1
end
dtor 2
#0 [internal function]: D->__destruct()
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn foreach_live_loop_cleanup() {
    super::assert_php(
        r#"<?php
// cleanup_live_vars(op_num, catch_op_num) frees the loops a try block
// abandons before the catch body runs (execute.c:4891), so the
// iterator's destructor runs first -- and an exception it throws replaces the
// pending one.
class I extends ArrayIterator
{
    public function __destruct()
    {
        echo "dtor\n";
        throw new Error("from dtor");
    }
}

try {
    foreach (new I([1, 2]) as $x) {
        throw new Error("from body");
    }
} catch (Throwable $e) {
    echo "caught ", $e->getMessage(), "\n";
}
echo "end\n";
"#,
        b"dtor\ncaught from dtor\nend\n",
        0,
    );
}

#[test]
fn frame_retirement_reentry() {
    super::assert_php(
        super::shared::DESTRUCTOR_FRAME_RETIREMENT_REENTRY,
        r#"local traceDepth>__destruct>forwardingCall
used traceDepth>__destruct>forwardingCall
unused traceDepth>__destruct>unusedReturn>forwardingCall
local-unused traceDepth>__destruct>forwardingCall
abandoned traceDepth>__destruct>relayInterrupted>catchInterrupted
relay traceDepth>__destruct>catchInterrupted
local failed 0
abandoned traceDepth>__destruct>relayInterrupted>catchInterrupted
relay traceDepth>__destruct>catchInterrupted
local failed 0
abandoned traceDepth>__destruct>catchInterrupted
finally
local failed
result failed local failed
bool(true)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn frame_slot_owners() {
    super::assert_php(
        super::shared::DESTRUCTOR_FRAME_SLOT_OWNERS,
        r#"release first-0
release last-0
saved array-0
release array-0
counter 1
release first-1
release array-1
release last-1
unwind
counter 2
release first-2
release last-2
saved array-2
release array-2
counter 3
release wide
release member
release member
release wide
release tail
release caller
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn frameless_call_events() {
    super::assert_php(
        super::shared::DESTRUCTOR_FRAMELESS_CALL_EVENTS,
        r#"drop 0
value 0
drop 5
drop 10
drop 1
value 1
drop 6
active
drop 11
drop 2
caught child
drop 7
active
drop 12
drop 3
value 3
drop 8
active
drop 13
drop 4
value 4
drop 9
active
drop 14
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn shared_slot_release() {
    super::assert_php(
        super::shared::DESTRUCTOR_SHARED_SLOT_RELEASE,
        r#"bool(true)
drop array
string(5) "array"
NULL
bool(true)
drop object
string(6) "object"
NULL
last reference
drop reference
string(9) "reference"
done
string(9) "suspended"
drop suspended
string(9) "suspended"
closed
"#
        .as_bytes(),
        0,
    );
}
