#[test]
fn cast_to_object() {
    super::assert_php(
        r#"<?php
// Bug #78379: `(object)` on an array holds its array in a property, and the
// collection releases that array with its object. The handles of the objects
// allocated afterwards start where the freed ones left off.
class C
{
    public $p;

    public function __construct()
    {
        $this->p = (object) ["x" => [1]];
    }
}

#[AllowDynamicProperties]
class E
{
}

$e = new E();
$e->f = new E();
$e->f->e = $e;
$e->a = new C();
$e = null;
gc_collect_cycles();
var_dump(new C());
"#,
        r#"object(C)#1 (1) {
  ["p"]=>
  object(stdClass)#2 (1) {
    ["x"]=>
    array(1) {
      [0]=>
      int(1)
    }
  }
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn collection_identity() {
    super::assert_php(
        super::shared::GC_COLLECTION_IDENTITY,
        r#"bool(true)
bool(true)
bool(true)
bool(true)
int(1)
bool(true)
bool(true)
int(3)
bool(true)
bool(true)
int(256)
bool(true)
finalize
int(0)
bool(true)
bool(true)
array(1) {
  [0]=>
  int(0)
}
array(1) {
  [0]=>
  int(7)
}
array(1) {
  [0]=>
  int(0)
}
bool(true)
int(0)
finalize
int(0)
bool(true)
bool(true)
array(1) {
  [0]=>
  int(1)
}
array(1) {
  [0]=>
  int(7)
}
array(1) {
  [0]=>
  int(1)
}
bool(true)
int(0)
finalize
int(0)
bool(true)
bool(true)
array(1) {
  [0]=>
  int(2)
}
array(1) {
  [0]=>
  int(7)
}
array(1) {
  [0]=>
  int(2)
}
bool(true)
int(0)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn collector_array_reentry() {
    super::assert_php(
        super::shared::GC_COLLECTOR_ARRAY_REENTRY,
        r#"visit 1
destructor
array(2) {
  [1]=>
  int(12)
  [2]=>
  int(3)
}
int(1)
visit 12
visit 3
array(2) {
  [1]=>
  int(12)
  [2]=>
  int(3)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn cyclic_doubly_linked_list() {
    super::assert_php(
        r#"<?php
// Bug #77345: a cyclic doubly linked list built under GC pressure. Each node
// keeps the whole ring reachable, so the collector must traverse cycles that
// reach back into the buffer without recursing into a stack overflow.
class Node
{
    public $previous;
    public $next;
}

$first = new Node();
$first->previous = $first;
$first->next = $first;

$current = $first;
for ($i = 0; $i < 20000; $i++) {
    $node = new Node();
    $next = $current->next;
    $node->previous = $current;
    $current->next = $node;
    $node->next = $next;
    $next->previous = $node;
    $current = $next;
}

gc_collect_cycles();
var_dump('end');
"#,
        b"string(3) \"end\"\n",
        0,
    );
}

#[test]
fn foreach_reference_cache_unwind() {
    super::assert_php(
        super::shared::GC_FOREACH_REFERENCE_CACHE_UNWIND,
        b"unwind\nheld\nearly\nheld\ndrop owner\nbool(true)\n",
        0,
    );
}

#[test]
fn foreach_reference_observers() {
    super::assert_php(
        super::shared::GC_FOREACH_REFERENCE_OBSERVERS,
        r#"shared
shared
shared
nested
self
watch
D:ring
bool(true)
throw
x
D:throw
fiber
fiber
D:fiber

dtor
owner
D:owner
bool(true)
D:shared
D:replacement
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn foreach_reference_roots() {
    super::assert_php(
        super::shared::GC_FOREACH_REFERENCE_ROOTS,
        r#"insert alive 63 1
bool(true)
replace alive 63 1
bool(true)
foreach alive 63 1
bool(true)
splice alive 63 1
bool(true)
sort alive 63 1
bool(true)
61 61
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn foreach_scalar_overwrite() {
    super::assert_php(
        super::shared::GC_FOREACH_SCALAR_OVERWRITE,
        r#"int(1)
int(3)
int(1)
bool(false)
int(1)
float(2.5)
int(1)
NULL
int(1)
int(8)
int(1)
int(8)
int(1)
bool(true)
exit
bool(true)
int(8)
int(1)
int(3)
int(1)
bool(false)
int(1)
float(2.5)
int(1)
NULL
int(1)
int(8)
int(1)
int(8)
int(1)
bool(true)
exit
bool(true)
int(8)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn graph_release_order() {
    super::assert_php(
        super::shared::GC_GRAPH_RELEASE_ORDER,
        r#"3
b
c
a
bool(true)
int(1)
int(1)
bool(true)
int(0)
int(0)
drop keep
drop discard
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn identity_read_roots() {
    super::assert_php(
        super::shared::GC_IDENTITY_READ_ROOTS,
        b"bool(true)\nbool(true)\nbool(true)\nint(0)\nbool(true)\nint(0)\n",
        0,
    );
}

#[test]
fn leaf_method_roots() {
    super::assert_php(
        super::shared::GC_LEAF_METHOD_ROOTS,
        r#"read 1
read 1
read 1
ready 1
ready 1
ready 1
lookup 1
lookup 1
lookup 1
constant 1
constant 1
constant 1
update 1
update 1
update 1
change 1
change 1
change 1
implicit 0
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn property_read_roots() {
    super::assert_php(
        r#"<?php
class PropertyHolder {
    public object $item;

    public function __construct() {
        $this->item = new stdClass();
    }
}

$holder = new PropertyHolder();
gc_collect_cycles();
$literal = $holder->item;
echo gc_status()['roots'], "\n";

gc_collect_cycles();
$name = 'item';
$dynamic = $holder->$name;
echo gc_status()['roots'], "\n";
var_dump($literal === $dynamic);

function read_property_argument(object $value): void {
    echo gc_status()['roots'], "\n";
}

gc_collect_cycles();
$call = 'read_property_argument';
$call($holder->item);

interface ReadableItem {}
interface WritableItem {}
class Item implements ReadableItem, WritableItem {}
class_alias(Item::class, 'ItemAlias');

function read_named_argument(ItemAlias $value): void {
    echo gc_status()['roots'], "\n";
}

function read_intersection_argument(ReadableItem&WritableItem &$value): void {
    echo gc_status()['roots'], "\n";
}

$holder->item = new Item();
gc_collect_cycles();
$call = 'read_named_argument';
$call($holder->item);

$item = &$holder->item;
gc_collect_cycles();
read_intersection_argument($item);

function make_return_item(): Item {
    return new Item();
}

gc_collect_cycles();
$returned = make_return_item();
echo gc_status()['roots'], "\n";

function read_global_item(): Item {
    return $GLOBALS['item'];
}

gc_collect_cycles();
$global = read_global_item();
echo gc_status()['roots'], "\n";
var_dump($global === $item);
"#,
        b"0\n0\nbool(true)\n0\n0\n0\n0\n0\nbool(true)\n",
        0,
    );
}

#[test]
fn root_buffer_reuse() {
    super::assert_php(
        super::shared::GC_ROOT_BUFFER_REUSE,
        r#"int(1)
bool(true)
int(0)
int(2)
bool(true)
int(0)
int(64)
bool(true)
int(0)
int(65)
bool(true)
int(0)
int(3)
bool(true)
int(0)
int(4)
bool(true)
int(0)
int(129)
bool(true)
int(0)
int(130)
bool(true)
int(0)
int(2)
bool(true)
int(0)
int(3)
bool(true)
int(0)
int(1)
bool(true)
int(0)
int(2)
bool(true)
int(0)
int(200)
int(100)
int(100)
int(0)
int(200)
int(100)
int(100)
int(0)
int(200)
int(100)
int(100)
int(0)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn setter_argument_roots() {
    super::assert_php(
        super::shared::GC_SETTER_ARGUMENT_ROOTS,
        r#"typed 2
plain 2
fluent 2
bool(true)
bool(true)
typed 2
plain 2
fluent 2
bool(true)
bool(true)
typed 2
plain 2
fluent 2
bool(true)
bool(true)
typed 2
plain 2
fluent 2
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn shared_cycle_handles() {
    super::assert_php(
        r#"<?php
// Each node in the ring can have a second edge to any node, or none.
// Consecutive calls also exercise reuse of holes in the root buffer.
class SharedCycleNode {
    public $next;
    public $extra;
}
function cycleHandles($a, $b, $c) {
    $nodes = [new SharedCycleNode, new SharedCycleNode, new SharedCycleNode];
    $ids = [
        spl_object_id($nodes[0]) => 'a',
        spl_object_id($nodes[1]) => 'b',
        spl_object_id($nodes[2]) => 'c',
    ];
    for ($i = 0; $i < 3; ++$i) $nodes[$i]->next = $nodes[($i + 1) % 3];
    foreach ([$a, $b, $c] as $i => $to) {
        if ($to >= 0) $nodes[$i]->extra = $nodes[$to];
    }
    unset($nodes);
    echo "$a/$b/$c ", gc_collect_cycles(), " ";
    $more = [new SharedCycleNode, new SharedCycleNode, new SharedCycleNode];
    foreach ($more as $object) echo $ids[spl_object_id($object)] ?? '-';
    echo "\n";
}
for ($a = -1; $a < 3; ++$a) {
    for ($b = -1; $b < 3; ++$b) {
        for ($c = -1; $c < 3; ++$c) cycleHandles($a, $b, $c);
    }
}
"#,
        r#"-1/-1/-1 3 abc
-1/-1/0 3 bca
-1/-1/1 3 bca
-1/-1/2 3 cab
-1/0/-1 3 bac
-1/0/0 3 bac
-1/0/1 3 bac
-1/0/2 3 cab
-1/1/-1 3 bca
-1/1/0 3 bca
-1/1/1 3 bca
-1/1/2 3 cab
-1/2/-1 3 bca
-1/2/0 3 bca
-1/2/1 3 bca
-1/2/2 3 cab
0/-1/-1 3 abc
0/-1/0 3 abc
0/-1/1 3 abc
0/-1/2 3 cab
0/0/-1 3 abc
0/0/0 3 abc
0/0/1 3 abc
0/0/2 3 cab
0/1/-1 3 abc
0/1/0 3 abc
0/1/1 3 abc
0/1/2 3 cab
0/2/-1 3 abc
0/2/0 3 abc
0/2/1 3 abc
0/2/2 3 cab
1/-1/-1 3 bca
1/-1/0 3 bca
1/-1/1 3 bca
1/-1/2 3 cab
1/0/-1 3 bac
1/0/0 3 bac
1/0/1 3 bac
1/0/2 3 cab
1/1/-1 3 bca
1/1/0 3 bca
1/1/1 3 bca
1/1/2 3 cab
1/2/-1 3 bca
1/2/0 3 bca
1/2/1 3 bca
1/2/2 3 cab
2/-1/-1 3 acb
2/-1/0 3 acb
2/-1/1 3 acb
2/-1/2 3 cab
2/0/-1 3 acb
2/0/0 3 acb
2/0/1 3 acb
2/0/2 3 cab
2/1/-1 3 acb
2/1/0 3 acb
2/1/1 3 acb
2/1/2 3 cab
2/2/-1 3 acb
2/2/0 3 acb
2/2/1 3 acb
2/2/2 3 cab
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn threshold_holes() {
    super::assert_php(
        r#"<?php
class ThresholdNode { public $next; }

gc_collect_cycles();
$live = [];
$limit = gc_status()['threshold'] - 1;
for ($i = 0; $i < $limit; ++$i) {
    $node = new ThresholdNode;
    $live[] = $node;
    unset($node);
}
$before = gc_status();
unset($live[1], $live[3]);
for ($i = 0; $i < 2; ++$i) {
    $node = new ThresholdNode;
    $live[] = $node;
    unset($node);
}
$after = gc_status();
var_dump($before['roots'], $after['roots'], $after['runs'] - $before['runs']);
unset($live);
gc_collect_cycles();

class ThresholdFinalizer {
    public $cycle;
    function __destruct() {
        $head = $tail = new ThresholdNode;
        for ($i = 1; $i < 100; ++$i) $tail = $tail->next = new ThresholdNode;
        $tail->next = $head;
    }
}
$owner = new ThresholdFinalizer;
$owner->cycle = $owner;
unset($owner);
var_dump(gc_collect_cycles(), gc_collect_cycles());
"#,
        b"int(10000)\nint(10000)\nint(0)\nint(101)\nint(0)\n",
        0,
    );
}

#[test]
fn typed_property_read_pin() {
    super::assert_php(
        super::shared::GC_TYPED_PROPERTY_READ_PIN,
        b"object(ReadPinCounter)#1 (1) {\n  [\"value\"]=>\n  int(2)\n}\n",
        0,
    );
}
