//! Observations from PHP 8.5 with the ds 2.0.0 extension under -n.

#[test]
fn direct_calls() {
    super::Case::new("ds/direct_calls.php", r#"<?php
class Noisy {
    function __construct(public $n) {}
    function __destruct() { echo "dtor {$this->n}\n"; }
}
class K implements Ds\Key {
    function __construct(public $v) {}
    function hash() { return $this->v; }
    function equals($o): bool { return $o->v === $this->v; }
}
function attempt($f) {
    try { var_dump($f()); } catch (Throwable $e) { echo get_class($e), ': ', $e->getMessage(), "\n"; }
}
function run() {
    $s = new Ds\Seq;
    var_dump($s->isEmpty(), $s->count());
    for ($i = 0; $i < 20; $i++) { $s->push($i); $s->unshift(-$i); }
    var_dump($s->count(), $s->get(3), $s->get('4'), $s->first(), $s->last(), $s->pop(), $s->shift(), $s->remove(2));
    $s->push(new Noisy(1)); $s->pop();
    $r = 5; $alias = &$r; $s->push($r); var_dump($s->pop(), $s->COUNT());
    $s->clear();
    attempt(fn() => $s->pop());
    attempt(fn() => $s->get(1));
    attempt(fn() => $s->count(1));

    $m = new Ds\Map;
    foreach ([1, '1', 1.0, true, false, null, 4294967297] as $i => $k) { $m->put($k, "v$i"); }
    foreach ([1, '1', 1.0, true, false, null, 4294967297] as $k) { var_dump($m->get($k), $m->hasKey($k)); }
    $m->put(new K(7), 'k');
    var_dump($m->hasKey(7), $m->get(7, 'none'), $m->get(new K(7)));
    $m->put('o', new Noisy(2)); $m->put('o', 3);
    var_dump($m->remove('o'), $m->remove('o', 'gone'), $m->isEmpty(), $m->count());
    attempt(fn() => $m->get('missing'));
    attempt(fn() => $m->remove('missing'));

    $set = new Ds\Set;
    for ($i = 0; $i < 30; $i++) { $set->add($i); $set->add($i); }
    for ($i = 0; $i < 30; $i += 3) { $set->remove($i); }
    $set->reverse();
    var_dump($set->count(), $set->contains(3), $set->contains(4), $set->get(0), $set->isEmpty());

    $h = new Ds\Heap;
    for ($i = 0; $i < 40; $i++) { $h->push(($i * 17) % 23); }
    $h->push(10.5);
    var_dump($h->peek(), $h->count());
    $out = [];
    while (!$h->isEmpty()) { $out[] = $h->pop(); }
    echo implode(',', $out), "\n";
    $min = new Ds\Heap([3, 1, 2], fn($a, $b) => $b <=> $a);
    $min->push(0);
    var_dump($min->pop(), $min->pop());
    attempt(fn() => $h->pop());
}
run();
"#)
        .check(r#"bool(true)
int(0)
int(40)
int(-16)
int(-15)
int(-19)
int(19)
int(19)
int(-19)
int(-16)
dtor 1
int(5)
int(37)
UnderflowException: Unexpected empty state
OutOfRangeException: Index out of range: 1
ArgumentCountError: Ds\Seq::count() expects exactly 0 arguments, 1 given
string(2) "v0"
bool(true)
string(2) "v1"
bool(true)
string(2) "v2"
bool(true)
string(2) "v3"
bool(true)
string(2) "v4"
bool(true)
string(2) "v5"
bool(true)
string(2) "v6"
bool(true)
bool(false)
string(4) "none"
string(1) "k"
dtor 2
int(3)
string(4) "gone"
bool(false)
int(8)
OutOfBoundsException: Key not found
OutOfBoundsException: Key not found
int(20)
bool(false)
bool(true)
int(29)
bool(false)
int(22)
int(41)
22,22,21,21,20,20,19,19,18,17,17,16,16,15,15,14,14,13,12,11,11,10.5,10,10,9,9,8,8,7,6,5,5,4,4,3,3,2,2,1,0,0
int(0)
int(1)
UnderflowException: Unexpected empty state
"#.as_bytes(), 0);
}

#[test]
fn edges() {
    super::Case::new(
        "ds/edges.php",
        r#"<?php
function caught(callable $fn) {
    try {
        $fn();
        echo "no-throw\n";
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}

caught(fn() => (new Ds\Seq)->first());
caught(fn() => (new Ds\Seq)->last());
caught(fn() => (new Ds\Seq)->pop());
caught(fn() => (new Ds\Seq)->shift());
caught(fn() => (new Ds\Seq([1]))->get(3));
caught(fn() => (new Ds\Seq([1]))[-1]);
caught(fn() => (new Ds\Seq)->allocate(-1));
caught(fn() => (new Ds\Map)->get("x"));
caught(fn() => (new Ds\Map)->first());
caught(fn() => (new Ds\Set)->first());
caught(fn() => (new Ds\Set([1]))[3]);
caught(fn() => (new Ds\Heap)->peek());
caught(fn() => (new Ds\Heap)->pop());
caught(function () { foreach (new Ds\Seq([1]) as &$v) {} });

$seq = new Ds\Seq([1, 2, 3]);
$seen = [];
foreach ($seq as $v) {
    $seen[] = $v;
    if ($v === 1) {
        $seq->push(9);
        $seq->remove(0);
    }
}
var_export($seen);
echo "\n";
var_export($seq->toArray());
echo "\n";

$map = new Ds\Map(["a" => 1, "b" => 2, "c" => 3]);
$seen = [];
foreach ($map as $k => $v) {
    $seen[] = "$k=$v";
    if ($k === "b") {
        $map->remove("a");
        $map["d"] = 4;
    }
}
var_export($seen);
echo "\n";
var_export($map->toArray());
echo "\n";

$set = new Ds\Set([1, 2, 3]);
$seen = [];
foreach ($set as $v) {
    $seen[] = $v;
    if ($v === 2) {
        $set->remove(1);
        $set->add(4);
    }
}
var_export($seen);
echo "\n";
var_export($set->toArray());
echo "\n";

class Boom {
    public function __construct(public $id) {}
    public function __destruct() { echo "dtor {$this->id}\n"; }
}
$seq = new Ds\Seq([new Boom(1), new Boom(2)]);
$seq->clear();
echo "after clear\n";
$map = new Ds\Map(["a" => new Boom(3)]);
$map["a"] = new Boom(4);
echo "after overwrite\n";
unset($map, $seq);

$seq = new Ds\Seq([new Ds\Seq([1])]);
$seq[0][0] = 7;
var_export($seq[0]->toArray());
echo "\n";

$map = new Ds\Map();
$map["n"] = new Ds\Map(["x" => 1]);
$map["n"]["x"] = 2;
var_export($map["n"]->toArray());
echo "\n";

$a = new Ds\Seq();
$b = new Ds\Seq([$a]);
$a->push($b);
gc_collect_cycles();
echo "cycle ok\n";

$seq = new Ds\Seq([3, 1, 2]);
$seq->sort(function ($a, $b) { return $b <=> $a; });
var_export($seq->toArray());
echo "\n";

var_export((new Ds\Seq([1, 2])) == (new Ds\Seq([1, 2])));
echo "\n";
var_export(serialize(new Ds\Map(["a" => 1])));
echo "\n";
var_export(unserialize(serialize(new Ds\Set([1, 2])))->toArray());
echo "\n";
"#,
    )
    .check(
        r#"UnderflowException: Unexpected empty state
UnderflowException: Unexpected empty state
UnderflowException: Unexpected empty state
UnderflowException: Unexpected empty state
OutOfRangeException: Index out of range: 3, expected 0 <= x <= 0
OutOfRangeException: Index out of range: -1, expected 0 <= x <= 0
OutOfRangeException: Capacity must be non-negative, -1 given
OutOfBoundsException: Key not found
UnderflowException: Unexpected empty state
UnderflowException: Unexpected empty state
OutOfRangeException: Index out of range: 3, expected 0 <= x <= 0
UnderflowException: Unexpected empty state
UnderflowException: Unexpected empty state
Error: Iterating by reference is not supported
array (
  0 => 1,
  1 => 2,
  2 => 3,
)
array (
  0 => 2,
  1 => 3,
  2 => 9,
)
array (
  0 => 'a=1',
  1 => 'b=2',
  2 => 'c=3',
)
array (
  'b' => 2,
  'c' => 3,
  'd' => 4,
)
array (
  0 => 1,
  1 => 2,
  2 => 3,
)
array (
  0 => 2,
  1 => 3,
  2 => 4,
)
dtor 1
dtor 2
after clear
dtor 3
after overwrite
dtor 4
array (
  0 => 7,
)
array (
  'x' => 2,
)
cycle ok
array (
  0 => 3,
  1 => 2,
  2 => 1,
)
true
'O:6:"Ds\\Map":1:{i:0;a:2:{i:0;s:1:"a";i:1;i:1;}}'
array (
  0 => 1,
  1 => 2,
)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn map_set_heap() {
    super::Case::new("ds/map_set_heap.php", r#"<?php
$map = new Ds\Map(["a" => 1, "b" => 2]);
$map["c"] = 3;
var_dump($map->get("a"), $map->toArray(), $map->keys()->toArray(), $map->hasKey("z"));
try {
    $map->get("z");
} catch (Throwable $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
var_dump($map->get("z", 9));
foreach ($map as $k => $v) {
    echo "$k=$v\n";
}
var_dump(json_encode($map));
var_dump($map->union(new Ds\Map(["a" => 9, "d" => 4]))->toArray());

$set = new Ds\Set([1, "1", 1]);
$set[] = 2;
var_dump($set->toArray(), $set->contains(1, "1"), $set[0]);
var_dump($set->xor(new Ds\Set([2, 3]))->toArray());

$heap = new Ds\Heap([3, 1, 2]);
var_dump($heap->toArray(), $heap->pop(), $heap->peek());
foreach (new Ds\Heap([3, 1, 2]) as $k => $v) {
    echo "heap $k=$v\n";
}
var_dump((new Ds\Heap([1, 3, 2], fn($a, $b) => $b <=> $a))->toArray());

$pair = new Ds\Pair("k", "v");
var_dump($pair->key, $pair->value, $pair->toArray(), json_encode($pair));

class KeyId implements Ds\Key {
    public function __construct(public $id) {}
    public function hash() { return $this->id; }
    public function equals($other): bool { return $other instanceof KeyId && $other->id === $this->id; }
}
$keyed = new Ds\Map();
$keyed[new KeyId(1)] = "a";
var_dump($keyed->hasKey(new KeyId(1)), $keyed->get(new KeyId(1)));
"#)
        .check(r#"int(1)
array(3) {
  ["a"]=>
  int(1)
  ["b"]=>
  int(2)
  ["c"]=>
  int(3)
}
array(3) {
  [0]=>
  string(1) "a"
  [1]=>
  string(1) "b"
  [2]=>
  string(1) "c"
}
bool(false)
OutOfBoundsException: Key not found
int(9)
a=1
b=2
c=3
string(19) "{"a":1,"b":2,"c":3}"
array(4) {
  ["a"]=>
  int(9)
  ["b"]=>
  int(2)
  ["c"]=>
  int(3)
  ["d"]=>
  int(4)
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  string(1) "1"
  [2]=>
  int(2)
}
bool(true)
int(1)
array(3) {
  [0]=>
  int(1)
  [1]=>
  string(1) "1"
  [2]=>
  int(3)
}
array(3) {
  [0]=>
  int(3)
  [1]=>
  int(2)
  [2]=>
  int(1)
}
int(3)
int(2)
heap 0=3
heap 1=2
heap 2=1
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  int(3)
}
string(1) "k"
string(1) "v"
array(2) {
  ["key"]=>
  string(1) "k"
  ["value"]=>
  string(1) "v"
}
string(23) "{"key":"k","value":"v"}"
bool(true)
string(1) "a"
"#.as_bytes(), 0);
}

#[test]
fn methods() {
    super::Case::new("ds/methods.php", r#"<?php
function show($label, $value) {
    echo $label, "=";
    var_export($value);
    echo "\n";
}

$seq = new Ds\Seq();
$seq->allocate(20);
show("seq.capacity>=", $seq->capacity() >= 20);
$seq->push(1, 2, 3);
$seq->unshift(0);
$seq->insert(2, 9);
$seq->set(0, 8);
show("seq.array", $seq->toArray());
show("seq.get", $seq->get(2));
show("seq.first", $seq->first());
show("seq.last", $seq->last());
show("seq.find", $seq->find(9));
show("seq.contains", $seq->contains(8, 3));
show("seq.join", $seq->join("-"));
show("seq.sum", $seq->sum());
show("seq.slice", $seq->slice(1, 2)->toArray());
show("seq.reversed", $seq->reversed()->toArray());
$seq->rotate(-1);
show("seq.rotate", $seq->toArray());
$rev = $seq->copy();
$rev->reverse();
show("seq.reverse", $rev->toArray());
$seq->sort();
show("seq.sort", $seq->toArray());
show("seq.sorted", $seq->sorted(fn($a, $b) => $b <=> $a)->toArray());
$seq->apply(fn($v) => $v + 1);
show("seq.apply", $seq->toArray());
show("seq.map", $seq->map(fn($v) => $v * 2)->toArray());
show("seq.filter", $seq->filter(fn($v) => $v > 5)->toArray());
show("seq.reduce", $seq->reduce(fn($c, $v) => $c + $v, 0));
show("seq.merge", $seq->merge([10])->toArray());
show("seq.remove", $seq->remove(0));
show("seq.pop", $seq->pop());
show("seq.shift", $seq->shift());
$copy = $seq->copy();
$copy->clear();
show("seq.copy", [$seq->count(), $copy->isEmpty()]);

$map = new Ds\Map();
$map->allocate(16);
$map->put("a", 1);
$map->putAll(["b" => 2, "c" => 3]);
$map["d"] = 4;
show("map.array", $map->toArray());
show("map.get", $map->get("b"));
show("map.get.default", $map->get("z", null));
show("map.hasKey", $map->hasKey("c"));
show("map.hasValue", $map->hasValue(4));
show("map.keys", $map->keys()->toArray());
show("map.values", $map->values()->toArray());
show("map.pairs", array_map(fn($p) => [$p->key, $p->value], $map->pairs()->toArray()));
show("map.first", [$map->first()->key, $map->first()->value]);
show("map.last", [$map->last()->key, $map->last()->value]);
show("map.skip", [$map->skip(1)->key, $map->skip(1)->value]);
show("map.slice", $map->slice(1, 2)->toArray());
show("map.reversed", $map->reversed()->toArray());
$map->reverse();
show("map.reverse", $map->toArray());
$map->ksort();
show("map.ksort", $map->toArray());
$map->sort();
show("map.sort", $map->toArray());
show("map.sorted", $map->sorted()->toArray());
show("map.ksorted", $map->ksorted()->toArray());
$map->apply(fn($k, $v) => $v + 10);
show("map.apply", $map->toArray());
show("map.map", $map->map(fn($k, $v) => $v * 2)->toArray());
show("map.filter", $map->filter(fn($k, $v) => $v > 22)->toArray());
show("map.reduce", $map->reduce(fn($c, $k, $v) => $c + $v, 0));
show("map.merge", $map->merge(["e" => 5])->toArray());
show("map.union", $map->union(new Ds\Map(["a" => 0, "z" => 9]))->toArray());
show("map.diff", $map->diff(new Ds\Map(["a" => 1]))->toArray());
show("map.intersect", $map->intersect(new Ds\Map(["b" => 0, "z" => 1]))->toArray());
show("map.xor", $map->xor(new Ds\Map(["b" => 0, "z" => 1]))->toArray());
show("map.remove", $map->remove("a"));
show("map.remove.default", $map->remove("missing", 7));
show("map.sum", $map->sum());
$map->clear();
show("map.empty", $map->isEmpty());

$set = new Ds\Set();
$set->allocate(16);
$set->add(1, "1", 1, 2);
$set[] = 3;
show("set.array", $set->toArray());
show("set.get", $set->get(1));
show("set.first", $set->first());
show("set.last", $set->last());
show("set.contains", $set->contains(1, "1"));
show("set.join", $set->join(","));
show("set.slice", $set->slice(1)->toArray());
show("set.reversed", $set->reversed()->toArray());
$set->reverse();
show("set.reverse", $set->toArray());
$set->sort();
show("set.sort", $set->toArray());
show("set.sorted", $set->sorted()->toArray());
show("set.map", $set->map(fn($v) => $v)->toArray());
show("set.filter", $set->filter(fn($v) => $v !== "1")->toArray());
show("set.reduce", $set->reduce(fn($c, $v) => $c . $v, ""));
show("set.merge", $set->merge([4])->toArray());
show("set.union", $set->union(new Ds\Set([3, 5]))->toArray());
show("set.diff", $set->diff(new Ds\Set([1]))->toArray());
show("set.intersect", $set->intersect(new Ds\Set([2, 9]))->toArray());
show("set.xor", $set->xor(new Ds\Set([2, 9]))->toArray());
$set->remove(1, 9);
show("set.remove", $set->toArray());
show("set.sum", (new Ds\Set([1, 2, 3]))->sum());
$set->clear();
show("set.empty", $set->isEmpty());

$heap = new Ds\Heap([2, 5, 1], fn($a, $b) => $a <=> $b);
$heap->allocate(16);
$heap->push(0, 9);
show("heap.peek", $heap->peek());
show("heap.array", $heap->toArray());
show("heap.pop", $heap->pop());
show("heap.copy", $heap->copy()->toArray());
$heap->clear();
show("heap.empty", $heap->isEmpty());

$pair = new Ds\Pair("k", ["v"]);
show("pair", [$pair->key, $pair->value, $pair->toArray(), $pair->jsonSerialize()]);
show("pair.clone", (clone $pair)->toArray());
show("fns", [Ds\seq([1])->toArray(), Ds\map(["a" => 1])->toArray(), Ds\set([1])->toArray(), Ds\heap([1])->toArray()]);
"#)
        .check(r#"seq.capacity>==true
seq.array=array (
  0 => 8,
  1 => 1,
  2 => 9,
  3 => 2,
  4 => 3,
)
seq.get=9
seq.first=8
seq.last=3
seq.find=2
seq.contains=true
seq.join='8-1-9-2-3'
seq.sum=23
seq.slice=array (
  0 => 1,
  1 => 9,
)
seq.reversed=array (
  0 => 3,
  1 => 2,
  2 => 9,
  3 => 1,
  4 => 8,
)
seq.rotate=array (
  0 => 3,
  1 => 8,
  2 => 1,
  3 => 9,
  4 => 2,
)
seq.reverse=array (
  0 => 2,
  1 => 9,
  2 => 1,
  3 => 8,
  4 => 3,
)
seq.sort=array (
  0 => 1,
  1 => 2,
  2 => 3,
  3 => 8,
  4 => 9,
)
seq.sorted=array (
  0 => 9,
  1 => 8,
  2 => 3,
  3 => 2,
  4 => 1,
)
seq.apply=array (
  0 => 2,
  1 => 3,
  2 => 4,
  3 => 9,
  4 => 10,
)
seq.map=array (
  0 => 4,
  1 => 6,
  2 => 8,
  3 => 18,
  4 => 20,
)
seq.filter=array (
  0 => 9,
  1 => 10,
)
seq.reduce=28
seq.merge=array (
  0 => 2,
  1 => 3,
  2 => 4,
  3 => 9,
  4 => 10,
  5 => 10,
)
seq.remove=2
seq.pop=10
seq.shift=3
seq.copy=array (
  0 => 2,
  1 => true,
)
map.array=array (
  'a' => 1,
  'b' => 2,
  'c' => 3,
  'd' => 4,
)
map.get=2
map.get.default=NULL
map.hasKey=true
map.hasValue=true
map.keys=array (
  0 => 'a',
  1 => 'b',
  2 => 'c',
  3 => 'd',
)
map.values=array (
  0 => 1,
  1 => 2,
  2 => 3,
  3 => 4,
)
map.pairs=array (
  0 => 
  array (
    0 => 'a',
    1 => 1,
  ),
  1 => 
  array (
    0 => 'b',
    1 => 2,
  ),
  2 => 
  array (
    0 => 'c',
    1 => 3,
  ),
  3 => 
  array (
    0 => 'd',
    1 => 4,
  ),
)
map.first=array (
  0 => 'a',
  1 => 1,
)
map.last=array (
  0 => 'd',
  1 => 4,
)
map.skip=array (
  0 => 'b',
  1 => 2,
)
map.slice=array (
  'b' => 2,
  'c' => 3,
)
map.reversed=array (
  'd' => 4,
  'c' => 3,
  'b' => 2,
  'a' => 1,
)
map.reverse=array (
  'd' => 4,
  'c' => 3,
  'b' => 2,
  'a' => 1,
)
map.ksort=array (
  'a' => 1,
  'b' => 2,
  'c' => 3,
  'd' => 4,
)
map.sort=array (
  'a' => 1,
  'b' => 2,
  'c' => 3,
  'd' => 4,
)
map.sorted=array (
  'a' => 1,
  'b' => 2,
  'c' => 3,
  'd' => 4,
)
map.ksorted=array (
  'a' => 1,
  'b' => 2,
  'c' => 3,
  'd' => 4,
)
map.apply=array (
  'a' => 11,
  'b' => 12,
  'c' => 13,
  'd' => 14,
)
map.map=array (
  'a' => 22,
  'b' => 24,
  'c' => 26,
  'd' => 28,
)
map.filter=array (
)
map.reduce=50
map.merge=array (
  'a' => 11,
  'b' => 12,
  'c' => 13,
  'd' => 14,
  'e' => 5,
)
map.union=array (
  'a' => 0,
  'b' => 12,
  'c' => 13,
  'd' => 14,
  'z' => 9,
)
map.diff=array (
  'b' => 12,
  'c' => 13,
  'd' => 14,
)
map.intersect=array (
  'b' => 12,
)
map.xor=array (
  'a' => 11,
  'c' => 13,
  'd' => 14,
  'z' => 1,
)
map.remove=11
map.remove.default=7
map.sum=39
map.empty=true
set.array=array (
  0 => 1,
  1 => '1',
  2 => 2,
  3 => 3,
)
set.get='1'
set.first=1
set.last=3
set.contains=true
set.join='1,1,2,3'
set.slice=array (
  0 => '1',
  1 => 2,
  2 => 3,
)
set.reversed=array (
  0 => 3,
  1 => 2,
  2 => '1',
  3 => 1,
)
set.reverse=array (
  0 => 3,
  1 => 2,
  2 => '1',
  3 => 1,
)
set.sort=array (
  0 => '1',
  1 => 1,
  2 => 2,
  3 => 3,
)
set.sorted=array (
  0 => '1',
  1 => 1,
  2 => 2,
  3 => 3,
)
set.map=array (
  0 => '1',
  1 => 1,
  2 => 2,
  3 => 3,
)
set.filter=array (
  0 => 1,
  1 => 2,
  2 => 3,
)
set.reduce='1123'
set.merge=array (
  0 => '1',
  1 => 1,
  2 => 2,
  3 => 3,
  4 => 4,
)
set.union=array (
  0 => '1',
  1 => 1,
  2 => 2,
  3 => 3,
  4 => 5,
)
set.diff=array (
  0 => '1',
  1 => 2,
  2 => 3,
)
set.intersect=array (
  0 => 2,
)
set.xor=array (
  0 => '1',
  1 => 1,
  2 => 3,
  3 => 9,
)
set.remove=array (
  0 => '1',
  1 => 2,
  2 => 3,
)
set.sum=6
set.empty=true
heap.peek=9
heap.array=array (
  0 => 9,
  1 => 5,
  2 => 2,
  3 => 1,
  4 => 0,
)
heap.pop=9
heap.copy=array (
  0 => 5,
  1 => 2,
  2 => 1,
  3 => 0,
)
heap.empty=true
pair=array (
  0 => 'k',
  1 => 
  array (
    0 => 'v',
  ),
  2 => 
  array (
    'key' => 'k',
    'value' => 
    array (
      0 => 'v',
    ),
  ),
  3 => 
  array (
    'key' => 'k',
    'value' => 
    array (
      0 => 'v',
    ),
  ),
)
pair.clone=array (
  'key' => 'k',
  'value' => 
  array (
    0 => 'v',
  ),
)
fns=array (
  0 => 
  array (
    0 => 1,
  ),
  1 => 
  array (
    'a' => 1,
  ),
  2 => 
  array (
    0 => 1,
  ),
  3 => 
  array (
    0 => 1,
  ),
)
"#.as_bytes(), 0);
}

#[test]
fn seq() {
    super::Case::new(
        "ds/seq.php",
        r#"<?php
$seq = new Ds\Seq([1, 2, 3]);
var_dump($seq->toArray());
var_dump($seq->getIterator() === $seq);
foreach ($seq as $k => $v) {
    echo "$k=$v\n";
}
$seq->push(4);
$seq->unshift(0);
$seq->insert(2, 9);
var_dump($seq->pop(), $seq->shift(), $seq->toArray());
var_dump($seq->contains(9, 2), $seq->find(9), $seq->capacity());
var_dump($seq->slice(1)->toArray());
$seq->rotate(1);
var_dump($seq->toArray());
var_dump($seq->join(","));
var_dump($seq->sum());
var_dump(Ds\seq([1, 2])->map(fn($v) => $v * 2)->toArray());
try {
    (new Ds\Seq)->pop();
} catch (Throwable $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
try {
    $seq["0"];
} catch (Throwable $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
var_dump(serialize(new Ds\Seq([1, 2])));
var_dump(unserialize(serialize(new Ds\Seq([1, 2])))->toArray());
var_dump(json_encode(new Ds\Seq([1, 2])));
$copy = $seq->copy();
$copy->push(99);
var_dump($seq->count(), $copy->count());
"#,
    )
    .check(
        r#"array(3) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  int(3)
}
bool(true)
0=1
1=2
2=3
int(4)
int(0)
array(4) {
  [0]=>
  int(1)
  [1]=>
  int(9)
  [2]=>
  int(2)
  [3]=>
  int(3)
}
bool(true)
int(1)
int(8)
array(3) {
  [0]=>
  int(9)
  [1]=>
  int(2)
  [2]=>
  int(3)
}
array(4) {
  [0]=>
  int(9)
  [1]=>
  int(2)
  [2]=>
  int(3)
  [3]=>
  int(1)
}
string(7) "9,2,3,1"
int(15)
array(2) {
  [0]=>
  int(2)
  [1]=>
  int(4)
}
UnderflowException: Unexpected empty state
TypeError: Index must be of type integer, string given
string(33) "O:6:"Ds\Seq":2:{i:0;i:1;i:1;i:2;}"
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
string(5) "[1,2]"
int(4)
int(5)
"#
        .as_bytes(),
        0,
    );
}
