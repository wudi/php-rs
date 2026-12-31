#[test]
fn array_as_props_override() {
    super::assert_php(
        r#"<?php
// ARRAY_AS_PROPS with overridden offset handlers: spl_array_read_property and
// friends fall back to offsetGet()/offsetSet()/offsetExists()/offsetUnset()
// (and an overridden offsetExists() makes property_exists() test truthiness).
class A extends ArrayObject
{
    public function __construct()
    {
        parent::__construct([], ArrayObject::ARRAY_AS_PROPS);
    }
    public function offsetExists($x): bool
    {
        echo "exists($x)\n";
        return parent::offsetExists($x);
    }
    public function offsetGet($x): mixed
    {
        echo "get($x)\n";
        return parent::offsetGet($x);
    }
    public function offsetSet($x, $v): void
    {
        echo "set($x)\n";
        parent::offsetSet($x, $v);
    }
    public function offsetUnset($x): void
    {
        echo "unset($x)\n";
        parent::offsetUnset($x);
    }
}
$a = new A;
$a->p = 1;
var_dump($a->p);
$a->n = null;
$q = $a->p;
var_dump(isset($a->p), empty($a->p), empty($a->n));
var_dump(property_exists($a, 'p'), property_exists($a, 'n'));
unset($a->p);
var_dump(isset($a->p));
"#,
        r#"set(p)
get(p)
int(1)
set(n)
get(p)
exists(p)
exists(p)
get(p)
exists(n)
get(n)
bool(true)
bool(false)
bool(true)
exists(p)
get(p)
exists(n)
get(n)
bool(true)
bool(false)
unset(p)
exists(p)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn array_iterator_cursor_after_end() {
    super::assert_php(
        r#"<?php
// hash_move_forward_ex stops at nNumUsed: a cursor parked past the end
// becomes valid again once offsetSet appends (bug77903).
$a = new ArrayIterator();
$a->rewind();
var_dump($a->valid(), $a->current());
$a->offsetSet(1, 1);
var_dump($a->valid(), $a->current());
$a->next();
var_dump($a->valid(), $a->current());
$a->offsetSet(4, 4);
var_dump($a->valid(), $a->current());
$a->next();
$a->next();
var_dump($a->valid(), $a->current());
$a->offsetSet(2, 2);
var_dump($a->valid(), $a->current());
"#,
        r#"bool(false)
NULL
bool(true)
int(1)
bool(false)
NULL
bool(true)
int(4)
bool(false)
NULL
bool(true)
int(2)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn array_iterator_cursor_initialization() {
    super::assert_php(
        super::shared::SPL_ARRAY_ITERATOR_CURSOR_INITIALIZATION,
        r#"none/sort [2,12]
none/exchange [0,30]
none/insert [2,12]
current/sort [4,14]
current/exchange [2,32]
current/insert [2,12]
rewind/sort [4,14]
rewind/exchange [2,32]
rewind/insert [2,12]
valid/sort [4,14]
valid/exchange [2,32]
valid/insert [2,12]
key/sort [4,14]
key/exchange [2,32]
key/insert [2,12]
seek/sort [4,14]
seek/exchange [2,32]
seek/insert [2,12]
foreach/sort [4,14]
foreach/exchange [2,32]
foreach/insert [2,12]
reference/sort [4,14]
reference/exchange [2,32]
reference/insert [2,12]
0/key [2,12]
0/current [2,12]
0/valid [2,12]
0/rewind [4,14]
1/key [3,13]
1/current [3,13]
1/valid [3,13]
1/rewind [0,10]
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn array_iterator_cursor_matrix() {
    super::assert_php(
        r#"<?php
// Each packed or string-keyed input is traversed intact and with one
// deletion at each possible position. Keep a COW copy for every mutation.
function inspectCursor(ArrayIterator $it): array {
    return [$it->valid(), $it->key(), $it->current(), $it->getArrayCopy()];
}

foreach ([range(10, 14), array_combine(range('a', 'e'), range(10, 14))] as $original) {
    foreach ([null, ...array_keys($original)] as $hole) {
        $input = $original;
        if ($hole !== null) unset($input[$hole]);
        $keys = array_keys($input);
        foreach (['read', 'reference', 'delete-current', 'delete-previous', 'seek-previous'] as $mode) {
            $it = new ArrayIterator($input);
            $visited = [];
            if ($mode === 'reference') {
                foreach ($it as $k => &$v) {
                    $v += 20;
                    $visited[] = [$k, $v, $it->key(), $it->current()];
                }
                unset($v);
            } elseif ($mode === 'seek-previous') {
                $it->seek(1);
                unset($it[$keys[0]]);
                $visited[] = inspectCursor($it);
                $it->next();
            } else {
                foreach ($it as $k => $v) {
                    if ($k === $keys[1]) {
                        if ($mode === 'delete-current') unset($it[$k]);
                        if ($mode === 'delete-previous') unset($it[$keys[0]]);
                    }
                    $visited[] = [$k, $v, $it->key(), $it->current()];
                }
            }
            echo json_encode([$hole, $mode, $input, $visited, inspectCursor($it)]), "\n";
        }
    }
}
"#,
        r#"[null,"read",[10,11,12,13,14],[[0,10,0,10],[1,11,1,11],[2,12,2,12],[3,13,3,13],[4,14,4,14]],[false,null,null,[10,11,12,13,14]]]
[null,"reference",[10,11,12,13,14],[[0,30,0,30],[1,31,1,31],[2,32,2,32],[3,33,3,33],[4,34,4,34]],[false,null,null,[30,31,32,33,34]]]
[null,"delete-current",[10,11,12,13,14],[[0,10,0,10],[1,11,2,12],[3,13,3,13],[4,14,4,14]],[false,null,null,{"0":10,"2":12,"3":13,"4":14}]]
[null,"delete-previous",[10,11,12,13,14],[[0,10,0,10],[1,11,1,11],[2,12,2,12],[3,13,3,13],[4,14,4,14]],[false,null,null,{"1":11,"2":12,"3":13,"4":14}]]
[null,"seek-previous",[10,11,12,13,14],[[true,1,11,{"1":11,"2":12,"3":13,"4":14}]],[true,2,12,{"1":11,"2":12,"3":13,"4":14}]]
[0,"read",{"1":11,"2":12,"3":13,"4":14},[[1,11,1,11],[2,12,2,12],[3,13,3,13],[4,14,4,14]],[false,null,null,{"1":11,"2":12,"3":13,"4":14}]]
[0,"reference",{"1":11,"2":12,"3":13,"4":14},[[1,31,1,31],[2,32,2,32],[3,33,3,33],[4,34,4,34]],[false,null,null,{"1":31,"2":32,"3":33,"4":34}]]
[0,"delete-current",{"1":11,"2":12,"3":13,"4":14},[[1,11,1,11],[2,12,3,13],[4,14,4,14]],[false,null,null,{"1":11,"3":13,"4":14}]]
[0,"delete-previous",{"1":11,"2":12,"3":13,"4":14},[[1,11,1,11],[2,12,2,12],[3,13,3,13],[4,14,4,14]],[false,null,null,{"2":12,"3":13,"4":14}]]
[0,"seek-previous",{"1":11,"2":12,"3":13,"4":14},[[true,2,12,{"2":12,"3":13,"4":14}]],[true,3,13,{"2":12,"3":13,"4":14}]]
[1,"read",{"0":10,"2":12,"3":13,"4":14},[[0,10,0,10],[2,12,2,12],[3,13,3,13],[4,14,4,14]],[false,null,null,{"0":10,"2":12,"3":13,"4":14}]]
[1,"reference",{"0":10,"2":12,"3":13,"4":14},[[0,30,0,30],[2,32,2,32],[3,33,3,33],[4,34,4,34]],[false,null,null,{"0":30,"2":32,"3":33,"4":34}]]
[1,"delete-current",{"0":10,"2":12,"3":13,"4":14},[[0,10,0,10],[2,12,3,13],[4,14,4,14]],[false,null,null,{"0":10,"3":13,"4":14}]]
[1,"delete-previous",{"0":10,"2":12,"3":13,"4":14},[[0,10,0,10],[2,12,2,12],[3,13,3,13],[4,14,4,14]],[false,null,null,{"2":12,"3":13,"4":14}]]
[1,"seek-previous",{"0":10,"2":12,"3":13,"4":14},[[true,2,12,{"2":12,"3":13,"4":14}]],[true,3,13,{"2":12,"3":13,"4":14}]]
[2,"read",{"0":10,"1":11,"3":13,"4":14},[[0,10,0,10],[1,11,1,11],[3,13,3,13],[4,14,4,14]],[false,null,null,{"0":10,"1":11,"3":13,"4":14}]]
[2,"reference",{"0":10,"1":11,"3":13,"4":14},[[0,30,0,30],[1,31,1,31],[3,33,3,33],[4,34,4,34]],[false,null,null,{"0":30,"1":31,"3":33,"4":34}]]
[2,"delete-current",{"0":10,"1":11,"3":13,"4":14},[[0,10,0,10],[1,11,3,13],[4,14,4,14]],[false,null,null,{"0":10,"3":13,"4":14}]]
[2,"delete-previous",{"0":10,"1":11,"3":13,"4":14},[[0,10,0,10],[1,11,1,11],[3,13,3,13],[4,14,4,14]],[false,null,null,{"1":11,"3":13,"4":14}]]
[2,"seek-previous",{"0":10,"1":11,"3":13,"4":14},[[true,1,11,{"1":11,"3":13,"4":14}]],[true,3,13,{"1":11,"3":13,"4":14}]]
[3,"read",{"0":10,"1":11,"2":12,"4":14},[[0,10,0,10],[1,11,1,11],[2,12,2,12],[4,14,4,14]],[false,null,null,{"0":10,"1":11,"2":12,"4":14}]]
[3,"reference",{"0":10,"1":11,"2":12,"4":14},[[0,30,0,30],[1,31,1,31],[2,32,2,32],[4,34,4,34]],[false,null,null,{"0":30,"1":31,"2":32,"4":34}]]
[3,"delete-current",{"0":10,"1":11,"2":12,"4":14},[[0,10,0,10],[1,11,2,12],[4,14,4,14]],[false,null,null,{"0":10,"2":12,"4":14}]]
[3,"delete-previous",{"0":10,"1":11,"2":12,"4":14},[[0,10,0,10],[1,11,1,11],[2,12,2,12],[4,14,4,14]],[false,null,null,{"1":11,"2":12,"4":14}]]
[3,"seek-previous",{"0":10,"1":11,"2":12,"4":14},[[true,1,11,{"1":11,"2":12,"4":14}]],[true,2,12,{"1":11,"2":12,"4":14}]]
[4,"read",[10,11,12,13],[[0,10,0,10],[1,11,1,11],[2,12,2,12],[3,13,3,13]],[false,null,null,[10,11,12,13]]]
[4,"reference",[10,11,12,13],[[0,30,0,30],[1,31,1,31],[2,32,2,32],[3,33,3,33]],[false,null,null,[30,31,32,33]]]
[4,"delete-current",[10,11,12,13],[[0,10,0,10],[1,11,2,12],[3,13,3,13]],[false,null,null,{"0":10,"2":12,"3":13}]]
[4,"delete-previous",[10,11,12,13],[[0,10,0,10],[1,11,1,11],[2,12,2,12],[3,13,3,13]],[false,null,null,{"1":11,"2":12,"3":13}]]
[4,"seek-previous",[10,11,12,13],[[true,1,11,{"1":11,"2":12,"3":13}]],[true,2,12,{"1":11,"2":12,"3":13}]]
[null,"read",{"a":10,"b":11,"c":12,"d":13,"e":14},[["a",10,"a",10],["b",11,"b",11],["c",12,"c",12],["d",13,"d",13],["e",14,"e",14]],[false,null,null,{"a":10,"b":11,"c":12,"d":13,"e":14}]]
[null,"reference",{"a":10,"b":11,"c":12,"d":13,"e":14},[["a",30,"a",30],["b",31,"b",31],["c",32,"c",32],["d",33,"d",33],["e",34,"e",34]],[false,null,null,{"a":30,"b":31,"c":32,"d":33,"e":34}]]
[null,"delete-current",{"a":10,"b":11,"c":12,"d":13,"e":14},[["a",10,"a",10],["b",11,"c",12],["d",13,"d",13],["e",14,"e",14]],[false,null,null,{"a":10,"c":12,"d":13,"e":14}]]
[null,"delete-previous",{"a":10,"b":11,"c":12,"d":13,"e":14},[["a",10,"a",10],["b",11,"b",11],["c",12,"c",12],["d",13,"d",13],["e",14,"e",14]],[false,null,null,{"b":11,"c":12,"d":13,"e":14}]]
[null,"seek-previous",{"a":10,"b":11,"c":12,"d":13,"e":14},[[true,"b",11,{"b":11,"c":12,"d":13,"e":14}]],[true,"c",12,{"b":11,"c":12,"d":13,"e":14}]]
["a","read",{"b":11,"c":12,"d":13,"e":14},[["b",11,"b",11],["c",12,"c",12],["d",13,"d",13],["e",14,"e",14]],[false,null,null,{"b":11,"c":12,"d":13,"e":14}]]
["a","reference",{"b":11,"c":12,"d":13,"e":14},[["b",31,"b",31],["c",32,"c",32],["d",33,"d",33],["e",34,"e",34]],[false,null,null,{"b":31,"c":32,"d":33,"e":34}]]
["a","delete-current",{"b":11,"c":12,"d":13,"e":14},[["b",11,"b",11],["c",12,"d",13],["e",14,"e",14]],[false,null,null,{"b":11,"d":13,"e":14}]]
["a","delete-previous",{"b":11,"c":12,"d":13,"e":14},[["b",11,"b",11],["c",12,"c",12],["d",13,"d",13],["e",14,"e",14]],[false,null,null,{"c":12,"d":13,"e":14}]]
["a","seek-previous",{"b":11,"c":12,"d":13,"e":14},[[true,"c",12,{"c":12,"d":13,"e":14}]],[true,"d",13,{"c":12,"d":13,"e":14}]]
["b","read",{"a":10,"c":12,"d":13,"e":14},[["a",10,"a",10],["c",12,"c",12],["d",13,"d",13],["e",14,"e",14]],[false,null,null,{"a":10,"c":12,"d":13,"e":14}]]
["b","reference",{"a":10,"c":12,"d":13,"e":14},[["a",30,"a",30],["c",32,"c",32],["d",33,"d",33],["e",34,"e",34]],[false,null,null,{"a":30,"c":32,"d":33,"e":34}]]
["b","delete-current",{"a":10,"c":12,"d":13,"e":14},[["a",10,"a",10],["c",12,"d",13],["e",14,"e",14]],[false,null,null,{"a":10,"d":13,"e":14}]]
["b","delete-previous",{"a":10,"c":12,"d":13,"e":14},[["a",10,"a",10],["c",12,"c",12],["d",13,"d",13],["e",14,"e",14]],[false,null,null,{"c":12,"d":13,"e":14}]]
["b","seek-previous",{"a":10,"c":12,"d":13,"e":14},[[true,"c",12,{"c":12,"d":13,"e":14}]],[true,"d",13,{"c":12,"d":13,"e":14}]]
["c","read",{"a":10,"b":11,"d":13,"e":14},[["a",10,"a",10],["b",11,"b",11],["d",13,"d",13],["e",14,"e",14]],[false,null,null,{"a":10,"b":11,"d":13,"e":14}]]
["c","reference",{"a":10,"b":11,"d":13,"e":14},[["a",30,"a",30],["b",31,"b",31],["d",33,"d",33],["e",34,"e",34]],[false,null,null,{"a":30,"b":31,"d":33,"e":34}]]
["c","delete-current",{"a":10,"b":11,"d":13,"e":14},[["a",10,"a",10],["b",11,"d",13],["e",14,"e",14]],[false,null,null,{"a":10,"d":13,"e":14}]]
["c","delete-previous",{"a":10,"b":11,"d":13,"e":14},[["a",10,"a",10],["b",11,"b",11],["d",13,"d",13],["e",14,"e",14]],[false,null,null,{"b":11,"d":13,"e":14}]]
["c","seek-previous",{"a":10,"b":11,"d":13,"e":14},[[true,"b",11,{"b":11,"d":13,"e":14}]],[true,"d",13,{"b":11,"d":13,"e":14}]]
["d","read",{"a":10,"b":11,"c":12,"e":14},[["a",10,"a",10],["b",11,"b",11],["c",12,"c",12],["e",14,"e",14]],[false,null,null,{"a":10,"b":11,"c":12,"e":14}]]
["d","reference",{"a":10,"b":11,"c":12,"e":14},[["a",30,"a",30],["b",31,"b",31],["c",32,"c",32],["e",34,"e",34]],[false,null,null,{"a":30,"b":31,"c":32,"e":34}]]
["d","delete-current",{"a":10,"b":11,"c":12,"e":14},[["a",10,"a",10],["b",11,"c",12],["e",14,"e",14]],[false,null,null,{"a":10,"c":12,"e":14}]]
["d","delete-previous",{"a":10,"b":11,"c":12,"e":14},[["a",10,"a",10],["b",11,"b",11],["c",12,"c",12],["e",14,"e",14]],[false,null,null,{"b":11,"c":12,"e":14}]]
["d","seek-previous",{"a":10,"b":11,"c":12,"e":14},[[true,"b",11,{"b":11,"c":12,"e":14}]],[true,"c",12,{"b":11,"c":12,"e":14}]]
["e","read",{"a":10,"b":11,"c":12,"d":13},[["a",10,"a",10],["b",11,"b",11],["c",12,"c",12],["d",13,"d",13]],[false,null,null,{"a":10,"b":11,"c":12,"d":13}]]
["e","reference",{"a":10,"b":11,"c":12,"d":13},[["a",30,"a",30],["b",31,"b",31],["c",32,"c",32],["d",33,"d",33]],[false,null,null,{"a":30,"b":31,"c":32,"d":33}]]
["e","delete-current",{"a":10,"b":11,"c":12,"d":13},[["a",10,"a",10],["b",11,"c",12],["d",13,"d",13]],[false,null,null,{"a":10,"c":12,"d":13}]]
["e","delete-previous",{"a":10,"b":11,"c":12,"d":13},[["a",10,"a",10],["b",11,"b",11],["c",12,"c",12],["d",13,"d",13]],[false,null,null,{"b":11,"c":12,"d":13}]]
["e","seek-previous",{"a":10,"b":11,"c":12,"d":13},[[true,"b",11,{"b":11,"c":12,"d":13}]],[true,"c",12,{"b":11,"c":12,"d":13}]]
"#.as_bytes(),
        0,
    );
}

#[test]
fn array_iterator_cursor_observers() {
    super::assert_php(
        r#"<?php
function show($label, $it) {
    echo $label, ':', $it->valid() ? '1' : '0', ':', json_encode($it->key()), ':', json_encode($it->current()), "\n";
}

echo "holes\n";
$a = new ArrayObject([10, 20, 30, 40]);
$it = $a->getIterator();
foreach ($it as $k => &$v) { echo "$k=$v\n"; if ($k === 1) unset($a[0]); }
unset($v); show('after-ref', $it);
$it->rewind(); show('rewind', $it);
$it->seek(1); unset($a[1]); show('seek-hole', $it);

echo "reentry\n";
class ReenterIterator extends ArrayIterator {
    public function current(): mixed { echo 'current('; parent::current(); echo ")\n"; return parent::current(); }
}
$r = new ReenterIterator(['a' => 1, 'b' => 2]);
foreach ($r as $k => $v) { echo "$k=$v\n"; if ($k === 'a') { $r->append(3); $r->rewind(); show('inner', $r); $r->seek(1); } }
show('outer-end', $r);

echo "typed\n";
class TypedHolder { public int $n = 1; }
$h = new TypedHolder; $it = new ArrayIterator(['x' => $h, 'y' => 2]);
foreach ($it as $k => &$v) { try { if ($k === 'x') $v->n = 'bad'; } catch (Throwable $e) { echo get_class($e), "\n"; } }
unset($v); show('typed-end', $it);

echo "shared\n";
$owner = new ArrayObject(['a' => 1, 'b' => 2, 'c' => 3]);
$one = $owner->getIterator(); $two = $owner->getIterator();
$one->rewind(); $two->seek(1); unset($owner['a']); $owner['d'] = 4;
show('one', $one); show('two', $two); $one->next(); show('one-next', $one); $two->next(); show('two-next', $two);
"#,
        r#"holes
0=10
1=20
2=30
3=40
after-ref:0:null:null
rewind:1:1:20
seek-hole:1:2:30
reentry
current()
a=1
inner:1:"a":current()
1
current()
0=3
outer-end:0:null:current()
null
typed
TypeError
typed-end:0:null:null
shared
one:1:"b":2
two:1:"b":2
one-next:1:"c":3
two-next:1:"c":3
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn array_iterator_cursor_unwind() {
    super::assert_php(
        super::shared::SPL_ARRAY_ITERATOR_CURSOR_UNWIND,
        r#"body:a
body:b
destruct:a
finally:[true,"b",20,["b","c"]]
caught:RuntimeException stop /case.php:27
catch:[true,"b",20,["b","c"]]
after-next:[true,"c",30,["b","c"]]
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn array_iterator_holes() {
    super::assert_php(
        super::shared::SPL_ARRAY_ITERATOR_HOLES,
        r#"{"1":31,"2":32,"3":33,"4":34}
[true,3,33]
[true,4,34]
[true,4,34]
[false,null,null]
[true,5,55]
{"0":30,"2":32,"3":33,"4":34}
[true,3,33]
[true,4,34]
[true,4,34]
[false,null,null]
[true,5,55]
{"0":30,"1":31,"3":33,"4":34}
[true,3,33]
[true,4,34]
[true,4,34]
[false,null,null]
[true,5,55]
{"0":30,"1":31,"2":32,"4":34}
[true,2,32]
[true,4,34]
[true,4,34]
[false,null,null]
[true,5,55]
[30,31,32,33]
[true,2,32]
[true,3,33]
[true,3,33]
[false,null,null]
[true,5,55]
{"b":31,"c":32,"d":33,"e":34}
[true,"d",33]
[true,"e",34]
[true,"e",34]
[false,null,null]
[true,0,55]
{"a":30,"c":32,"d":33,"e":34}
[true,"d",33]
[true,"e",34]
[true,"e",34]
[false,null,null]
[true,0,55]
{"a":30,"b":31,"d":33,"e":34}
[true,"d",33]
[true,"e",34]
[true,"e",34]
[false,null,null]
[true,0,55]
{"a":30,"b":31,"c":32,"e":34}
[true,"c",32]
[true,"e",34]
[true,"e",34]
[false,null,null]
[true,0,55]
{"a":30,"b":31,"c":32,"d":33}
[true,"c",32]
[true,"d",33]
[true,"d",33]
[false,null,null]
[true,0,55]
[true,"e",5]
[true,"g",7]
[true,"f",6]
[true,"a",1]
[true,"g",7]
[true,3,53]
[true,0,7]
0=10
1=20
2=30
3=40
[true,4,99]
[true,5,88]
int(2)
bool(true)
int(3)
[true,4,14]
[true,3,33]
[true,"d",13]
[true,2,32]
[true,5,35]
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn array_object() {
    super::assert_php(
        r#"<?php
$ao = new ArrayObject(["a" => 1, "b" => 2]);
echo count($ao), "|", $ao->count(), "\n";
$ao["c"] = 3;
echo $ao["a"], "|", $ao["c"], "|", isset($ao["b"]) ? "y" : "n", "\n";
foreach ($ao as $k => $v) { echo "$k=$v "; }
echo "\n";
$ai = new ArrayIterator(["x", "y"]);
$ai->rewind();
while ($ai->valid()) {
    echo $ai->key(), ":", $ai->current(), " ";
    $ai->next();
}
echo "\n";
$ao2 = new ArrayObject([5, 3, 1]);
$ao2->asort();
echo implode(",", $ao2->getArrayCopy()), "\n";
var_dump($ao->offsetExists("a"), $ao->offsetGet("b"));
"#,
        b"2|2\n1|3|y\na=1 b=2 c=3 \n0:x 1:y \n1,3,5\nbool(true)\nint(2)\n",
        0,
    );
}

#[test]
fn array_object_assign_ref_dim() {
    super::assert_php(
        r#"<?php
// ASSIGN_REF into an ArrayObject/ArrayIterator dimension goes through
// read_dimension(BP_VAR_W), so the slot itself becomes a reference; a NULL
// offset (`$a[] = &$x`) is not a slot and errors.
$x = 1;
$a = new ArrayObject([0]);
$a[0] = &$x;
$x = 5;
var_dump($a, $a->getArrayCopy());

$i = new ArrayIterator([0]);
$i[0] = &$x;
$x = 6;
var_dump($i);

$y = 1;
$b = new ArrayObject([0]);
try {
    $b[] = &$y;
} catch (Error $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
var_dump($b);

// a missing key is created and bound
$c = new ArrayObject();
$c['k'] = &$y;
$y = 9;
var_dump($c['k']);
"#,
        r#"object(ArrayObject)#1 (1) {
  ["storage":"ArrayObject":private]=>
  array(1) {
    [0]=>
    &int(5)
  }
}
array(1) {
  [0]=>
  &int(5)
}
object(ArrayIterator)#2 (1) {
  ["storage":"ArrayIterator":private]=>
  array(1) {
    [0]=>
    &int(6)
  }
}

Notice: Indirect modification of overloaded element of ArrayObject has no effect in /case.php on line 19
Error: Cannot assign by reference to an array dimension of an object
object(ArrayObject)#3 (1) {
  ["storage":"ArrayObject":private]=>
  array(1) {
    [0]=>
    int(0)
  }
}
int(9)
"#.as_bytes(),
        0,
    );
}

#[test]
fn array_object_empty_offsetget_override() {
    super::assert_php(
        r#"<?php
// spl_array_has_dimension_ex: a subclass that overrides only offsetGet() has
// its own offsetExists() inherited, so isset() reads the store directly while
// empty() goes through the overridden offsetGet().
class GetOnly extends ArrayObject
{
    public function offsetGet($offset): mixed
    {
        echo "offsetGet($offset)\n";
        return parent::offsetGet($offset);
    }
}
$o = new GetOnly(['empty' => '', 'null' => null, 'zero' => 0]);
var_dump(isset($o['empty']), empty($o['empty']));
var_dump(isset($o['null']), empty($o['null']));
var_dump(isset($o['zero']), empty($o['zero']));
var_dump(isset($o['missing']), empty($o['missing']));
"#,
        r#"offsetGet(empty)
bool(true)
bool(true)
offsetGet(null)
bool(false)
bool(true)
offsetGet(zero)
bool(true)
bool(true)
bool(false)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn array_object_foreach() {
    super::assert_php(
        r#"<?php
$ao = new ArrayObject(["x" => 10, "y" => 20]);
foreach ($ao as $k => $v) {
    echo "$k=$v ";
}
echo "\n";
$ai = new ArrayIterator([1, 2, 3]);
foreach ($ai as $k => $v) {
    echo "$k=$v ";
}
echo "\n";
echo count($ai), "\n";
"#,
        b"x=10 y=20 \n0=1 1=2 2=3 \n3\n",
        0,
    );
}

#[test]
fn array_object_illegal_offset() {
    super::assert_php(
        r#"<?php
// illegal_container_offset through spl_array (ext/spl/spl_array.c)
$ao = new ArrayObject([1, 2, 3]);
foreach (['read', 'write', 'ref', 'isset', 'unset'] as $op) {
    try {
        switch ($op) {
            case 'read': var_dump($ao[[]]); break;
            case 'write': $ao[[]] = 1; break;
            case 'ref': $r =& $ao[[]]; break;
            case 'isset': var_dump(isset($ao[[]])); break;
            case 'unset': unset($ao[[]]); break;
        }
        echo "$op: ok\n";
    } catch (TypeError $e) {
        echo "$op: ", $e->getMessage(), "\n";
    }
}
foreach (['offsetGet', 'offsetSet', 'offsetExists', 'offsetUnset'] as $m) {
    try {
        switch ($m) {
            case 'offsetGet': $ao->offsetGet([]); break;
            case 'offsetSet': $ao->offsetSet([], 1); break;
            case 'offsetExists': var_dump($ao->offsetExists([])); break;
            case 'offsetUnset': $ao->offsetUnset([]); break;
        }
        echo "$m: ok\n";
    } catch (TypeError $e) {
        echo "$m: ", $e->getMessage(), "\n";
    }
}
// a subclass that overrides offsetSet/offsetUnset takes the method path
class MyAO extends ArrayObject {
    public function offsetSet($k, $v): void { echo "ovr set\n"; }
    public function offsetUnset($k): void { echo "ovr unset\n"; }
}
$m = new MyAO([1]);
$m[[]] = 1;
unset($m[[]]);
var_dump($ao->getArrayCopy());
"#,
        r#"read: Cannot access offset of type array on ArrayObject
write: Cannot access offset of type array on ArrayObject
ref: Cannot access offset of type array on ArrayObject
isset: Cannot access offset of type array in isset or empty
unset: Cannot unset offset of type array on ArrayObject
offsetGet: Cannot access offset of type array on ArrayObject
offsetSet: Cannot access offset of type array on ArrayObject
offsetExists: Cannot access offset of type array in isset or empty
offsetUnset: Cannot unset offset of type array on ArrayObject
ovr set
ovr unset
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  int(3)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn array_object_incdec_missing_key() {
    super::assert_php(
        r#"<?php
// $ao[$k]++ is a BP_VAR_RW fetch in PHP (FETCH_DIM_INCDEC), so a missing key
// warns and is created; the same for += and a null offset (empty string).
$y = new ArrayObject();
var_dump($y[NULL]);
var_dump($y[NULL]++);
var_dump($y->getArrayCopy());

$z = new ArrayObject();
var_dump($z['x']++);
var_dump($z['y'] += 1);
var_dump($z->getArrayCopy());
"#,
        r#"
Deprecated: Using null as an array offset is deprecated, use an empty string instead in /case.php on line 5

Warning: Undefined array key "" in /case.php on line 5
NULL

Deprecated: Using null as an array offset is deprecated, use an empty string instead in /case.php on line 6

Warning: Undefined array key "" in /case.php on line 6
NULL
array(1) {
  [""]=>
  int(1)
}

Warning: Undefined array key "x" in /case.php on line 10
NULL

Warning: Undefined array key "y" in /case.php on line 11
int(1)
array(2) {
  ["x"]=>
  int(1)
  ["y"]=>
  int(1)
}
"#.as_bytes(),
        0,
    );
}

#[test]
fn array_object_props() {
    super::assert_php(
        r#"<?php
// ArrayObject::ARRAY_AS_PROPS property handlers (ext/spl/spl_array.c)
class C extends ArrayObject {
    public $p = 'object property';
    private $x = 'secret';
    static function go($c) { var_dump($c->x); }
}
$ao = new C(['p' => 'array element', 'x' => 'public']);
$ao->setFlags(ArrayObject::ARRAY_AS_PROPS);
// a declared property wins; an invisible one falls back to the store
var_dump(isset($ao->p), $ao->p);
C::go($ao);
var_dump($ao->x);
unset($ao->p);
var_dump(isset($ao->p), $ao->p);
unset($ao->p);
var_dump(isset($ao->p));

// isset/empty on the store
$a = new ArrayObject(['b' => null, 37 => null]);
var_dump(isset($a['b']), isset($a[37]), isset($a['nope']));
var_dump(empty($a['b']), empty($a[37]), empty($a['nope']));
$b = new ArrayObject(['b' => '', 37 => false]);
var_dump(isset($b['b']), isset($b[37]), isset($b['nope']));
var_dump(empty($b['b']), empty($b[37]), empty($b['nope']));

// comparison looks at the store first
var_dump(new ArrayObject([0]) == new ArrayObject([1]));
var_dump(new ArrayObject([0]) == new ArrayObject([0]));
$c = new ArrayObject([0]);
$c->foo = 'bar';
var_dump(new ArrayObject([0]) == $c);

// get_mangled_object_vars skips SplFixedArray elements
$f = new SplFixedArray(2);
$f->x = 1;
var_dump(get_mangled_object_vars($f));

// seek rejects negative positions
$it = new ArrayIterator(range(0, 3));
try { $it->seek(-1); } catch (OutOfBoundsException $e) { echo $e->getMessage(), "\n"; }

// getConstants order
class Base { const BK = 'base'; const B2 = 2; }
class Derived extends Base { const K = 7; const K2 = 8; }
var_dump((new ReflectionClass('Derived'))->getConstants());
class GA { const GX = 1; const GY = 2; }
class GB extends GA { const GX = 10; }
var_dump((new ReflectionClass('GB'))->getConstants());
var_dump((new ReflectionClass('RecursiveArrayIterator'))->getConstants());
"#,
        r#"bool(true)
string(15) "object property"
string(6) "secret"
string(6) "public"
bool(true)
string(13) "array element"
bool(false)
bool(false)
bool(false)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)

Deprecated: Creation of dynamic property ArrayObject::$foo is deprecated in /case.php on line 31
bool(false)

Deprecated: Creation of dynamic property SplFixedArray::$x is deprecated in /case.php on line 36
array(1) {
  ["x"]=>
  int(1)
}
Seek position -1 is out of range
array(4) {
  ["K"]=>
  int(7)
  ["K2"]=>
  int(8)
  ["BK"]=>
  string(4) "base"
  ["B2"]=>
  int(2)
}
array(2) {
  ["GX"]=>
  int(10)
  ["GY"]=>
  int(2)
}
array(3) {
  ["STD_PROP_LIST"]=>
  int(1)
  ["ARRAY_AS_PROPS"]=>
  int(2)
  ["CHILD_ARRAYS_ONLY"]=>
  int(4)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn array_object_sort_object_backing() {
    super::assert_php(
        r#"<?php
// `spl_array_method` sorts `spl_array_get_hash_table()` directly, so when the
// store is an object's property table the sort reorders *that* table: the
// backing object (and every view of it) iterates in the sorted order while the
// values stay in their slots. ArrayIterator over an ArrayObject follows the
// ArrayObject's store (SPL_ARRAY_USE_OTHER).
class C
{
    public $x = 'b';
    public $z = 'c';
    public $a = 'a';
    private $b = 'aa';
}

$c = new C();
$ao = new ArrayObject($c);
$ao->asort();
var_dump($c);
foreach ($c as $k => $v) {
    echo "$k=$v\n";
}
echo json_encode($c), "\n";
echo serialize($c), "\n";

$o = (object)['a' => 2, 'b' => 1];
$ao2 = new ArrayObject($o);
$ao2->ksort(SORT_DESC);
var_dump($ao2->getArrayCopy());
var_dump($o);

// an array store keeps its own order; the ArrayObject sharing it follows
$arr = ['x' => 2, 'y' => 1];
$ao3 = new ArrayObject($arr);
$it = new ArrayIterator($ao3);
$ao3->asort();
var_dump($it->getArrayCopy(), $arr);
"#,
        b"\nDeprecated: ArrayObject::__construct(): Using an object as a backing array for ArrayObject is deprecated, as it allows violating class constraints and invariants in /case.php on line 16\nobject(C)#1 (4) {\n  [\"a\"]=>\n  string(1) \"a\"\n  [\"b\":\"C\":private]=>\n  string(2) \"aa\"\n  [\"x\"]=>\n  string(1) \"b\"\n  [\"z\"]=>\n  string(1) \"c\"\n}\na=a\nb=aa\nx=b\nz=c\n{\"a\":\"a\",\"x\":\"b\",\"z\":\"c\"}\nO:1:\"C\":4:{s:1:\"a\";s:1:\"a\";s:4:\"\0C\0b\";s:2:\"aa\";s:1:\"x\";s:1:\"b\";s:1:\"z\";s:1:\"c\";}\n\nDeprecated: ArrayObject::__construct(): Using an object as a backing array for ArrayObject is deprecated, as it allows violating class constraints and invariants in /case.php on line 26\narray(2) {\n  [\"a\"]=>\n  int(2)\n  [\"b\"]=>\n  int(1)\n}\nobject(stdClass)#3 (2) {\n  [\"a\"]=>\n  int(2)\n  [\"b\"]=>\n  int(1)\n}\n\nDeprecated: ArrayIterator::__construct(): Using an object as a backing array for ArrayIterator is deprecated, as it allows violating class constraints and invariants in /case.php on line 34\narray(2) {\n  [\"y\"]=>\n  int(1)\n  [\"x\"]=>\n  int(2)\n}\narray(2) {\n  [\"x\"]=>\n  int(2)\n  [\"y\"]=>\n  int(1)\n}\n",
        0,
    );
}

#[test]
fn array_object_subclass_append() {
    super::assert_php(
        r#"<?php
// spl_array_read_dimension_ex: an overridden offsetGet receives an UNDEF
// offset for $ao[], and the write fetch reports the indirect modification.
class B extends ArrayObject {
    public function offsetGet($offset): mixed {
        var_dump(__METHOD__, $offset);
        return 5;
    }
}
$b = new B;
try {
    $b[][5] = 'value';
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
var_dump($b);
try {
    $r = &$b[];
    var_dump($r);
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}

// an overriding offsetGet with a default sees the default, then the notice
class C extends ArrayObject {
    public function offsetGet($offset = 'default'): mixed {
        var_dump(__METHOD__, $offset);
        return ['x' => 1];
    }
}
$c = new C;
$c[][0] = 1;
var_dump($c);
"#,
        r#"
Notice: Indirect modification of overloaded element of B has no effect in /case.php on line 12
ArgumentCountError: B::offsetGet(): Argument #1 ($offset) not passed
object(B)#1 (1) {
  ["storage":"ArrayObject":private]=>
  array(0) {
  }
}

Notice: Indirect modification of overloaded element of B has no effect in /case.php on line 18
ArgumentCountError: B::offsetGet(): Argument #1 ($offset) not passed
string(12) "C::offsetGet"
string(7) "default"

Notice: Indirect modification of overloaded element of C has no effect in /case.php on line 32
object(C)#2 (1) {
  ["storage":"ArrayObject":private]=>
  array(0) {
  }
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn arrayobject_declared_reference() {
    super::assert_php(
        r#"<?php
class NativeSlotStorage {
    public $first = 'initial';
    public $second = 'second';
}
$storage = new NativeSlotStorage;
$array = new ArrayObject($storage);
$value = 'one';
$array['first'] =& $value;
$value = 'two';
var_dump($storage->first, $array['first']);
$other = 'three';
$array['second'] =& $other;
$other = 'four';
var_dump($storage->second, $array['second']);
unset($storage->first);
$array['first'] =& $value;
$value = 'five';
var_dump($storage->first, $array->getArrayCopy());
$nested = new ArrayObject($array);
$nested['first'] =& $other;
$other = 'six';
var_dump($storage->first, $array['first'], $nested['first'], $value);
"#,
        r#"
Deprecated: ArrayObject::__construct(): Using an object as a backing array for ArrayObject is deprecated, as it allows violating class constraints and invariants in /case.php on line 7
string(3) "two"
string(3) "two"
string(4) "four"
string(4) "four"
string(4) "five"
array(2) {
  ["first"]=>
  &string(4) "five"
  ["second"]=>
  &string(4) "four"
}

Deprecated: ArrayObject::__construct(): Using an object as a backing array for ArrayObject is deprecated, as it allows violating class constraints and invariants in /case.php on line 20
string(3) "six"
string(3) "six"
string(3) "six"
string(4) "five"
"#.as_bytes(),
        0,
    );
}

#[test]
fn arrayobject_storage_copy() {
    super::assert_php(
        r#"<?php
$a = new ArrayObject(['x' => 'one']);
$copy = $a->getArrayCopy();
$serialized = $a->__serialize();
$a['x'] = 'two';
$a[] = 'three';
var_dump($copy, $serialized[1], $a->getArrayCopy());
$old = $a->exchangeArray($serialized[1]);
$a['x'] = 'four';
var_dump($old, $serialized[1], $a->getArrayCopy());
"#,
        r#"array(1) {
  ["x"]=>
  string(3) "one"
}
array(2) {
  ["x"]=>
  string(3) "two"
  [0]=>
  string(5) "three"
}
array(2) {
  ["x"]=>
  string(3) "two"
  [0]=>
  string(5) "three"
}
array(2) {
  ["x"]=>
  string(3) "two"
  [0]=>
  string(5) "three"
}
array(2) {
  ["x"]=>
  string(3) "two"
  [0]=>
  string(5) "three"
}
array(2) {
  ["x"]=>
  string(4) "four"
  [0]=>
  string(5) "three"
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn autoload_register_resolves_scope() {
    super::assert_php(
        r#"<?php
// A registered autoloader is resolved when it is registered, at the scope of
// the registering user code (is_callable_ex uses the first parent user
// frame), so a protected method registered from inside its own class is called
// directly instead of through __call later (bug73896).
class Registrator
{
    public static function call($callable, array $args)
    {
        return call_user_func_array($callable, [$args]);
    }
}

class teLoader
{
    public function __construct()
    {
        Registrator::call('spl_autoload_register', [$this, 'autoload']);
    }

    public function __call($method, $args)
    {
        echo "__call $method\n";
        $this->doSomething();
    }

    protected function autoload($class)
    {
        echo "protected autoload($class)\n";
    }

    public function doSomething()
    {
        throw new teException();
    }
}

$teLoader = new teLoader();
try {
    new teChild();
} catch (Throwable $e) {
    echo "Exception: ", $e->getMessage(), "\n";
}

// a loader registered from global scope still goes through __call
class FromGlobal
{
    public function __call($m, $a) { echo "__call global $m\n"; }
    protected function autoload($class) { echo "protected global $class\n"; }
}
$g = new FromGlobal();
spl_autoload_register([$g, 'autoload']);
var_dump(spl_autoload_functions());
try {
    new FromGlobalMissing;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

// "self" resolves at the registering scope
class SelfLoader
{
    public static function init() { spl_autoload_register(['self', 'load']); }
    public static function load($class) { echo "self load $class\n"; }
}
SelfLoader::init();
var_dump(spl_autoload_functions()[2]);
try {
    new SelfMissing;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
"#,
        r#"__call autoload
__call autoload
Exception: Class "teException" not found
array(2) {
  [0]=>
  array(2) {
    [0]=>
    object(teLoader)#1 (0) {
    }
    [1]=>
    string(8) "autoload"
  }
  [1]=>
  array(2) {
    [0]=>
    object(FromGlobal)#3 (0) {
    }
    [1]=>
    string(8) "autoload"
  }
}
__call autoload
__call autoload
Class "teException" not found

Deprecated: Use of "self" in callables is deprecated in /case.php on line 63
array(2) {
  [0]=>
  string(10) "SelfLoader"
  [1]=>
  string(4) "load"
}
__call autoload
__call autoload
Class "teException" not found
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn caching_iterator_offset_key_type() {
    super::assert_php(
        r#"<?php
// CachingIterator::offset* take a string key (ZPP "S"), not a symtable key.
$it = new CachingIterator(new ArrayIterator([0, 'foo' => 1]), CachingIterator::FULL_CACHE);
foreach ($it as $v);
var_dump($it->offsetExists('0'), $it->offsetGet('foo'));
try {
    $it->offsetExists(new stdClass);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
try {
    $it->offsetGet([]);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump($it->offsetGet(null));
"#,
        r#"bool(true)
int(1)
CachingIterator::offsetExists(): Argument #1 ($key) must be of type string, stdClass given
CachingIterator::offsetGet(): Argument #1 ($key) must be of type string, array given

Deprecated: CachingIterator::offsetGet(): Passing null to parameter #1 ($key) of type string is deprecated in /case.php on line 16

Warning: Undefined array key "" in /case.php on line 16
NULL
"#.as_bytes(),
        0,
    );
}

#[test]
fn callback_byref_arg_warning() {
    super::assert_php(
        r#"<?php
// `call_function`: a by-value argument handed to a by-ref parameter
// warns "must be passed by reference, value given" and is wrapped in a
// reference, so the callee's write does not reach the caller's variable.
function f(&$x)
{
    $x = 5;
}
$x = 1;
call_user_func('f', $x);
var_dump($x);

$data = [[1, 2]];
$cb = new CallbackFilterIterator(new ArrayIterator($data), function (&$current) {
    $current['message'] = 'Test message';
    return true;
});
$cb->rewind();
var_dump($cb->current());
$cb->next();
"#,
        r#"
Warning: f(): Argument #1 ($x) must be passed by reference, value given in /case.php on line 10
int(1)

Warning: {closure:/case.php:14}(): Argument #1 ($current) must be passed by reference, value given in /case.php on line 18
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
"#.as_bytes(),
        0,
    );
}

#[test]
fn callback_reason_default() {
    super::assert_php(
        r#"<?php
// fcall_info_init's error for a non-string, non-array callback
try {
    new CallbackFilterIterator(new ArrayIterator([]), null);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
try {
    new CallbackFilterIterator(new ArrayIterator([]), []);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
"#,
        b"CallbackFilterIterator::__construct(): Argument #2 ($callback) must be a valid callback, no array or string given\nCallbackFilterIterator::__construct(): Argument #2 ($callback) must be a valid callback, array callback must have exactly two members\n",
        0,
    );
}

#[test]
fn count_cast_warning() {
    super::assert_php(
        r#"<?php
// php_get_long: count()'s return value goes through zval_get_long_func, which
// warns for an object and yields 1 (an array yields 0/1 silently).
class returnObject implements Countable
{
    #[ReturnTypeWillChange]
    function count() { return new stdClass; }
}
class returnArray implements Countable
{
    #[ReturnTypeWillChange]
    function count() { return [1, 2, 3]; }
}
class returnString implements Countable
{
    #[ReturnTypeWillChange]
    function count() { return "hello"; }
}
var_dump(count(new returnObject));
var_dump(count(new returnArray));
var_dump(count(new returnString));

// usort()/array_intersect_ukey() feed the callback result through the same
// conversion
var_dump(usort($a = [3, 1, 2], fn($x, $y) => new stdClass), $a);
"#,
        r#"
Warning: Object of class stdClass could not be converted to int in /case.php on line 19
int(1)
int(1)
int(0)

Fatal error: Uncaught Error: usort(): Argument #1 ($array) could not be passed by reference in /case.php:25
Stack trace:
#0 {main}
  thrown in /case.php on line 25
"#.as_bytes(),
        255,
    );
}

#[test]
fn ctor_throw_releases_object() {
    super::assert_php(
        r#"<?php
// A NEW whose constructor throws releases the half-built object at the throw:
// its destructor is skipped and its handle goes back on the free list
// (LIVE_NEW cleanup in cleanup_live_vars).
class Dtor { public function __destruct() { echo "dtor ran\n"; } }
class Boom { public function __construct() { throw new Exception("boom"); } }

try { new Boom; } catch (Exception $e) { echo $e->getMessage(), "\n"; }
$a = new Dtor;
var_dump(spl_object_id($a));

try { $x = new Boom; } catch (Exception $e) { echo $e->getMessage(), "\n"; }
$b = new Dtor;
var_dump(spl_object_id($b));
"#,
        b"boom\nint(1)\nboom\nint(2)\ndtor ran\ndtor ran\n",
        0,
    );
}

#[test]
fn dllist() {
    super::assert_php(
        r#"<?php
// SplDoublyLinkedList: stack/queue ops, offsets, cursor and error classes.
$d = new SplDoublyLinkedList();
$d->push(1);
$d->push(2);
$d->unshift(0);
echo count($d), "|", $d->bottom(), "|", $d->top(), "|", $d->isEmpty() ? "y" : "n", "\n";
$d->add(1, 9);
echo implode(",", iterator_to_array($d)), "\n";
$d->offsetSet(2, 8);
$d->offsetSet(null, 7);
echo $d[1], "|", $d->offsetExists(4), "|", $d->offsetExists(5) ? "y" : "n", "\n";
unset($d[0]);
echo count($d), "|", $d->bottom(), "\n";
echo $d->pop(), "|", $d->shift(), "|", count($d), "\n";

$d->rewind();
while ($d->valid()) {
    echo $d->key(), ":", $d->current(), " ";
    $d->next();
}
echo "\n";
$d->rewind();
$d->prev();
var_dump($d->current());

foreach ([[fn() => $d->pop(), 1], [fn() => $d->shift(), 1], [fn() => $d->top(), 1], [fn() => $d->bottom(), 1]] as [$f]) {
    $e = new SplDoublyLinkedList();
    $e->push('x');
    $f();
    try {
        $f();
    } catch (Throwable $x) {
        echo get_class($x), ": ", $x->getMessage(), "\n";
    }
}

$r = new SplDoublyLinkedList();
foreach ([[0, 1], [1, 2], [-1, 3], ['x', 4]] as [$i, $v]) {
    try {
        $r->add($i, $v);
        echo "add ok ", count($r), "\n";
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}
foreach (['offsetGet', 'offsetExists', 'offsetUnset', 'offsetSet'] as $m) {
    try {
        $m === 'offsetSet' ? $r->$m(9, 1) : $r->$m(9);
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
    try {
        $m === 'offsetSet' ? $r->$m('s', 1) : $r->$m('s');
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}
"#,
        b"3|0|2|n\n0,9,1,2\n9|1|n\n4|9\n7|9|2\n0:8 1:2 \nNULL\n\nFatal error: Uncaught RuntimeException: Can't shift from an empty datastructure in /case.php:27\nStack trace:\n#0 /case.php(27): SplDoublyLinkedList->shift()\n#1 /case.php(30): {closure:/case.php:27}()\n#2 {main}\n  thrown in /case.php on line 27\n",
        255,
    );
}

#[test]
fn dllist_iteration() {
    super::assert_php(
        r#"<?php
// Iterator modes: LIFO/FIFO, delete-on-iterate, frozen SplQueue/SplStack,
// and subclass overrides switching to the user iterator protocol.
$s = new SplStack();
$s->push(1);
$s->push(2);
$s->push(3);
foreach ($s as $k => $v) {
    echo "$k=>$v ";
}
echo "|", $s->getIteratorMode(), "\n";
$q = new SplQueue();
$q->enqueue('a');
$q->enqueue('b');
echo $q->dequeue(), "|", $q->getIteratorMode(), "\n";
foreach ([[new SplQueue(), 2], [new SplStack(), 0], [new SplStack(), 4], [new SplStack(), 6], [new SplQueue(), -1]] as [$o, $m]) {
    try {
        echo $o->setIteratorMode($m), "\n";
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}

$d = new SplDoublyLinkedList();
$d->push('x');
$d->push('y');
$d->push('z');
$d->setIteratorMode(SplDoublyLinkedList::IT_MODE_DELETE);
foreach ($d as $k => $v) {
    echo "$k=>$v count=", count($d), "\n";
}
echo "after ", count($d), "\n";

// mode changes mid-loop do not affect the running iterator
$m = new SplDoublyLinkedList();
$m->push(1);
$m->push(2);
$m->push(3);
$m->setIteratorMode(SplDoublyLinkedList::IT_MODE_FIFO);
foreach ($m as $v) {
    $m->setIteratorMode(SplDoublyLinkedList::IT_MODE_LIFO);
    echo $v;
}
echo "\n";

// the foreach cursor is separate from the object's own cursor
$c = new SplDoublyLinkedList();
$c->push(1);
$c->push(2);
foreach ($c as $v) {
    echo $v, "@", $c->key(), " ";
}
echo "|", var_export($c->valid(), true), "\n";

class MyDll extends SplDoublyLinkedList
{
    public function rewind(): void { echo "[rewind]"; parent::rewind(); }
    public function valid(): bool { echo "[valid]"; return parent::valid(); }
    public function current(): mixed { echo "[cur]"; return parent::current(); }
    public function key(): int { echo "[key]"; return parent::key(); }
    public function next(): void { echo "[next]"; parent::next(); }
}
$o = new MyDll();
$o->push(1);
$o->push(2);
foreach ($o as $k => $v) {
    echo "$k=>$v\n";
}
try {
    foreach ($o as &$v) {
        $v = 0;
    }
} catch (Throwable $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
"#,
        r#"2=>3 1=>2 0=>1 |6
a|4
RuntimeException: Iterators' LIFO/FIFO modes for SplStack/SplQueue objects are frozen
RuntimeException: Iterators' LIFO/FIFO modes for SplStack/SplQueue objects are frozen
RuntimeException: Iterators' LIFO/FIFO modes for SplStack/SplQueue objects are frozen
6
RuntimeException: Iterators' LIFO/FIFO modes for SplStack/SplQueue objects are frozen
0=>x count=3
0=>y count=2
0=>z count=1
after 0
123
1@0 2@0 |false
[rewind][valid][cur][key]0=>1
[next][valid][cur][key]1=>2
[next][valid]Error: An iterator cannot be used with foreach by reference
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn dllist_serialize() {
    super::assert_php(
        r#"<?php
// SplDoublyLinkedList serialize()/unserialize()/__serialize()/__unserialize(),
// cloning, debug info and inherited properties.
$d = new SplDoublyLinkedList();
$d->push('a');
$d->push([1, 2]);
var_dump($d->serialize());
var_dump(serialize($d));
var_dump((new SplDoublyLinkedList())->serialize());

$u = new SplDoublyLinkedList();
$u->push('old');
$u->unserialize('i:2;:s:1:"a";:i:5;');
var_dump(count($u), $u->getIteratorMode(), $u->bottom(), $u->top());
$u->unserialize('');
var_dump(count($u));
foreach (['s:1:"a";', 'i:0;:i:1;:bad', 'x'] as $bad) {
    try {
        $u->unserialize($bad);
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}

$w = new SplDoublyLinkedList();
$w->push('x');
var_dump($w->__serialize());
$w->__unserialize([1, ['y', 'z'], []]);
var_dump(count($w), $w->getIteratorMode(), $w->top());
foreach ([[1, [], 5], []] as $bad) {
    try {
        $w->__unserialize($bad);
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}

class MyDll extends SplDoublyLinkedList
{
    public $p = 7;
    private $priv = 1;
}
$m = new MyDll();
$m->push(1);
var_dump($m->__serialize());
var_dump(serialize($m));
$n = unserialize(serialize($m));
var_dump($n->count(), $n->p);

print_r($d);
var_dump($m);

$q = new SplQueue();
$q->enqueue('a');
var_dump(serialize($q));
$c = clone $q;
$c->enqueue('b');
var_dump(count($q), count($c));

// the clone's cursor restarts at the head
$h = new SplDoublyLinkedList();
$h->push(1);
$h->push(2);
$h->rewind();
$h->next();
$i = clone $h;
var_dump($i->current(), $i->key(), $h->current(), $h->key());
"#,
        b"string(36) \"i:0;:s:1:\"a\";:a:2:{i:0;i:1;i:1;i:2;}\"\nstring(97) \"O:19:\"SplDoublyLinkedList\":3:{i:0;i:0;i:1;a:2:{i:0;s:1:\"a\";i:1;a:2:{i:0;i:1;i:1;i:2;}}i:2;a:0:{}}\"\nstring(4) \"i:0;\"\nint(2)\nint(2)\nstring(1) \"a\"\nint(5)\nint(2)\nUnexpectedValueException: Error at offset 8 of 8 bytes\nUnexpectedValueException: Error at offset 10 of 13 bytes\nUnexpectedValueException: Error at offset 0 of 1 bytes\narray(3) {\n  [0]=>\n  int(0)\n  [1]=>\n  array(1) {\n    [0]=>\n    string(1) \"x\"\n  }\n  [2]=>\n  array(0) {\n  }\n}\nint(3)\nint(1)\nstring(1) \"z\"\nUnexpectedValueException: Incomplete or ill-typed serialization data\nUnexpectedValueException: Incomplete or ill-typed serialization data\narray(3) {\n  [0]=>\n  int(0)\n  [1]=>\n  array(1) {\n    [0]=>\n    int(1)\n  }\n  [2]=>\n  array(2) {\n    [\"p\"]=>\n    int(7)\n    [\"\0MyDll\0priv\"]=>\n    int(1)\n  }\n}\nstring(87) \"O:5:\"MyDll\":3:{i:0;i:0;i:1;a:1:{i:0;i:1;}i:2;a:2:{s:1:\"p\";i:7;s:11:\"\0MyDll\0priv\";i:1;}}\"\nint(1)\nint(7)\nSplDoublyLinkedList Object\n(\n    [flags:SplDoublyLinkedList:private] => 0\n    [dllist:SplDoublyLinkedList:private] => Array\n        (\n            [0] => a\n            [1] => Array\n                (\n                    [0] => 1\n                    [1] => 2\n                )\n\n        )\n\n)\nobject(MyDll)#5 (4) {\n  [\"p\"]=>\n  int(7)\n  [\"priv\":\"MyDll\":private]=>\n  int(1)\n  [\"flags\":\"SplDoublyLinkedList\":private]=>\n  int(0)\n  [\"dllist\":\"SplDoublyLinkedList\":private]=>\n  array(1) {\n    [0]=>\n    int(1)\n  }\n}\nstring(59) \"O:8:\"SplQueue\":3:{i:0;i:4;i:1;a:1:{i:0;s:1:\"a\";}i:2;a:0:{}}\"\nint(1)\nint(2)\nint(1)\nint(0)\nint(2)\nint(1)\n",
        0,
    );
}

#[test]
fn exceptions() {
    super::assert_php(
        r#"<?php
$classes = [
    "LogicException", "BadFunctionCallException", "BadMethodCallException", "DomainException",
    "InvalidArgumentException", "LengthException", "OutOfRangeException", "RuntimeException",
    "OutOfBoundsException", "OverflowException", "RangeException", "UnderflowException",
    "UnexpectedValueException",
];
foreach ($classes as $c) {
    $e = new $c("msg", 3);
    echo $c, " < ", get_parent_class($e), " ", $e->getMessage(), " ", $e->getCode(), "\n";
}
try {
    throw new OutOfBoundsException("oob");
} catch (RuntimeException $e) {
    echo get_class($e), ":", $e->getMessage(), "\n";
}
"#,
        r#"LogicException < Exception msg 3
BadFunctionCallException < LogicException msg 3
BadMethodCallException < BadFunctionCallException msg 3
DomainException < LogicException msg 3
InvalidArgumentException < LogicException msg 3
LengthException < LogicException msg 3
OutOfRangeException < LogicException msg 3
RuntimeException < Exception msg 3
OutOfBoundsException < RuntimeException msg 3
OverflowException < RuntimeException msg 3
RangeException < RuntimeException msg 3
UnderflowException < RuntimeException msg 3
UnexpectedValueException < RuntimeException msg 3
OutOfBoundsException:oob
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn fixed_array_unserialize_refs() {
    super::assert_php(
        r#"<?php
// SplFixedArray::__unserialize() accepts data on a zero-sized array and
// dereferences the elements (gh20614).
$fa = new SplFixedArray(0);
$nr = 1;
$array = [&$nr];
$fa->__unserialize($array);
var_dump($fa);
unset($fa[0]);
var_dump($fa);
"#,
        b"object(SplFixedArray)#1 (1) {\n  [0]=>\n  int(1)\n}\nobject(SplFixedArray)#1 (1) {\n  [0]=>\n  NULL\n}\n",
        0,
    );
}

#[test]
fn fixedarray_setsize_dtor() {
    super::assert_php(
        r#"<?php
// SplFixedArray::setSize runs the removed elements' destructors after the new
// size is in place (spl_fixedarray_dtor_range sets array->size = from first),
// so getSize() inside them sees the target, and a setSize() they issue is
// applied once they have all run (cached_resize).
class InvalidDestructor
{
    public function __construct(
        private int $desiredSize,
        private SplFixedArray $obj,
    ) {}

    public function __destruct()
    {
        echo "In destructor\n";
        $this->obj->setSize($this->desiredSize);
        echo "Destroyed, size is now still ", $this->obj->getSize(), "\n";
    }
}

class DestructorLogger
{
    public function __construct(private int $id) {}

    public function __destruct()
    {
        echo "Destroyed the logger with id ", $this->id, "\n";
    }
}

function test(int $desiredSize)
{
    $obj = new SplFixedArray(5);
    $obj[0] = str_repeat("A", 10);
    $obj[1] = new DestructorLogger(1);
    $obj[2] = str_repeat('B', 10);
    $obj[3] = new InvalidDestructor($desiredSize, $obj);
    $obj[4] = new DestructorLogger(4);
    $obj->setSize(2);
    echo "Size is now ", $obj->getSize(), "\n";
    echo "Done\n";
}

test(1);
test(2);
test(10);

// a clear destroys the elements backwards
class Backwards
{
    public function __construct(private int $id) {}
    public function __destruct() { echo "clear ", $this->id, "\n"; }
}
$arr = new SplFixedArray(3);
$arr[0] = new Backwards(0);
$arr[1] = new Backwards(1);
$arr[2] = new Backwards(2);
$arr->setSize(0);
echo "size ", $arr->getSize(), "\n";
"#,
        r#"In destructor
Destroyed, size is now still 2
Destroyed the logger with id 4
Destroyed the logger with id 1
Size is now 1
Done
In destructor
Destroyed, size is now still 2
Destroyed the logger with id 4
Size is now 2
Done
Destroyed the logger with id 1
In destructor
Destroyed, size is now still 2
Destroyed the logger with id 4
Size is now 10
Done
Destroyed the logger with id 1
clear 2
clear 1
clear 0
size 0
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn generator_closed_iterator() {
    super::assert_php(
        r#"<?php
// A finished generator has no execute_data: constructing any SPL delegating
// iterator over it, or appending it to an AppendIterator, throws
// "Cannot traverse an already closed generator" (generator_get_iterator).
function g()
{
    yield 1;
}
$gen = g();
foreach ($gen as $v) {
}
try {
    new IteratorIterator($gen);
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
$gen2 = g();
$ai = new AppendIterator();
$ai->append($gen2);
var_dump(iterator_to_array($ai));
try {
    iterator_to_array($ai);
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
"#,
        r#"Cannot traverse an already closed generator
array(1) {
  [0]=>
  int(1)
}
Cannot traverse an already closed generator
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn heap() {
    super::assert_php(
        r#"<?php
// SplMaxHeap / SplMinHeap: ordering, top/extract/count/isEmpty, key() counting
// down from count-1, and the empty-heap exceptions.
$h = new SplMaxHeap();
foreach ([3, 1, 4, 1, 5, 9, 2, 6] as $v) {
    $h->insert($v);
}
echo count($h), " ", $h->count(), " ", var_export($h->isEmpty(), true), "\n";
echo $h->top(), "\n";
$out = [];
while (!$h->isEmpty()) {
    $out[] = $h->extract();
}
echo implode(",", $out), "\n";

$m = new SplMinHeap();
foreach ([3, 1, 4, 1, 5, 9, 2, 6] as $v) {
    $m->insert($v);
}
$out = [];
foreach ($m as $k => $v) {
    echo "$k=>$v ";
}
echo "\ncount after foreach ", count($m), "\n";

foreach ([new SplMaxHeap(), new SplMinHeap()] as $e) {
    foreach (['top', 'extract'] as $op) {
        try {
            $e->$op();
        } catch (RuntimeException $ex) {
            echo get_class($ex), ": ", $ex->getMessage(), "\n";
        }
    }
    var_dump($e->current(), $e->key(), $e->valid());
}

// key() on a non-consuming walk is the index from the top
$k = new SplMaxHeap();
foreach ([10, 30, 20] as $v) {
    $k->insert($v);
}
$k->rewind();
while ($k->valid()) {
    echo $k->key(), ":", $k->current(), " ";
    $k->next();
}
echo "\n";

// compare() without a subclass uses the builtin max/min ordering
$mx = new SplMaxHeap();
$mn = new SplMinHeap();
var_dump($mx->compare(1, 2), $mx->compare(2, 1), $mx->compare(2, 2));
var_dump($mn->compare(1, 2), $mn->compare(2, 1), $mn->compare(2, 2));

// clone copies the heap; extract on one leaves the other alone
$c = new SplMaxHeap();
$c->insert(10);
$c->insert(20);
$d = clone $c;
echo $d->extract(), " ", count($c), " ", count($d), "\n";
"#,
        b"8 8 false\n9\n9,6,5,4,3,2,1,1\n7=>1 6=>1 5=>2 4=>3 3=>4 2=>5 1=>6 0=>9 \ncount after foreach 0\nRuntimeException: Can't peek at an empty heap\nRuntimeException: Can't extract from an empty heap\nNULL\nint(-1)\nbool(false)\nRuntimeException: Can't peek at an empty heap\nRuntimeException: Can't extract from an empty heap\nNULL\nint(-1)\nbool(false)\n2:30 1:20 0:10 \n\nFatal error: Uncaught Error: Call to protected method SplMaxHeap::compare() from global scope in /case.php:52\nStack trace:\n#0 {main}\n  thrown in /case.php on line 52\n",
        255,
    );
}

#[test]
fn heap_corruption() {
    super::assert_php(
        r#"<?php
// Corruption / write-lock handling: a comparator that throws leaves the heap
// corrupted until recoverFromCorruption(), and re-entrant writes are refused.
class BadHeap extends SplMaxHeap
{
    public $fail = false;

    public function compare(mixed $a, mixed $b): int
    {
        if ($this->fail) {
            throw new Exception("boom");
        }
        return $a <=> $b;
    }
}

$b = new BadHeap();
$b->insert(1);
$b->fail = true;
try {
    $b->insert(2);
} catch (Exception $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
var_dump($b->isCorrupted());
foreach (['top', 'extract', 'insert'] as $op) {
    try {
        $op === 'insert' ? $b->insert(3) : $b->$op();
    } catch (RuntimeException $e) {
        echo $e->getMessage(), "\n";
    }
}
var_dump($b->recoverFromCorruption(), $b->isCorrupted());

// insert() from inside compare(): the write lock rejects the nested write
class ReenterHeap extends SplMaxHeap
{
    public $armed = false;

    public function compare(mixed $a, mixed $b): int
    {
        if ($this->armed) {
            $this->armed = false;
            try {
                $this->insert(99);
            } catch (RuntimeException $e) {
                echo "nested: ", $e->getMessage(), "\n";
            }
        }
        return $a <=> $b;
    }
}
$r = new ReenterHeap();
$r->insert(1);
$r->armed = true;
$r->insert(5);
echo count($r), "\n";

// foreach by reference is refused
$h = new SplMaxHeap();
$h->insert(1);
try {
    foreach ($h as &$v) {
        $v = 0;
    }
} catch (Error $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}

// __debugInfo reports the private flags/isCorrupted/heap slots
$d = new SplMaxHeap();
$d->insert(4);
$d->insert(9);
var_dump($d);

$q = new SplPriorityQueue();
$q->insert('a', 2);
var_dump($q);

// a subclass still reports the base class's private slot names
class SubPQ extends SplPriorityQueue
{
}
$s = new SubPQ();
$s->insert('b', 1);
var_dump($s);

// __unserialize rejects malformed state
foreach ([
    [[], ['flags' => 0]],
    [[], ['flags' => 0, 'heap_elements' => [['data' => 1]]]],
] as $data) {
    try {
        (new SplPriorityQueue())->__unserialize($data);
    } catch (Exception $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}
try {
    (new SplMaxHeap())->__unserialize([[], ['flags' => 5, 'heap_elements' => []]]);
} catch (Exception $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
"#,
        r#"Exception: boom
bool(true)
Heap is corrupted, heap properties are no longer ensured.
Heap is corrupted, heap properties are no longer ensured.
Heap is corrupted, heap properties are no longer ensured.
bool(true)
bool(false)
nested: Heap cannot be changed when it is already being modified.
2
Error: An iterator cannot be used with foreach by reference
object(SplMaxHeap)#3 (3) {
  ["flags":"SplHeap":private]=>
  int(0)
  ["isCorrupted":"SplHeap":private]=>
  bool(false)
  ["heap":"SplHeap":private]=>
  array(2) {
    [0]=>
    int(9)
    [1]=>
    int(4)
  }
}
object(SplPriorityQueue)#6 (3) {
  ["flags":"SplPriorityQueue":private]=>
  int(1)
  ["isCorrupted":"SplPriorityQueue":private]=>
  bool(false)
  ["heap":"SplPriorityQueue":private]=>
  array(1) {
    [0]=>
    array(2) {
      ["data"]=>
      string(1) "a"
      ["priority"]=>
      int(2)
    }
  }
}
object(SubPQ)#7 (3) {
  ["flags":"SplPriorityQueue":private]=>
  int(1)
  ["isCorrupted":"SplPriorityQueue":private]=>
  bool(false)
  ["heap":"SplPriorityQueue":private]=>
  array(1) {
    [0]=>
    array(2) {
      ["data"]=>
      string(1) "b"
      ["priority"]=>
      int(1)
    }
  }
}
Exception: Invalid serialization data for SplPriorityQueue object
Exception: Invalid serialization data for SplPriorityQueue object
Exception: Invalid serialization data for SplMaxHeap object
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn iterator_handles() {
    super::assert_php(
        r#"<?php
// Every get_iterator() call takes an object-store handle for its C-level
// wrapper (iterator_init), even though no PHP object is created, so the
// handles that follow are numbered around them. The wrapper is released after
// the wrapped object when a level is popped.
function p(string $label): void
{
    echo $label, " ", spl_object_id(new stdClass), "\n";
}

$ai = new ArrayIterator([1, 2]);
p("arrayiterator");
$it = new IteratorIterator($ai);
p("iteratoriterator");
$ap = new AppendIterator;
p("appenditerator");
$ap->append(new ArrayIterator([1]));
p("append");
$li = new LimitIterator($ai, 0, 1);
p("limit");
$ci = new CachingIterator($ai);
p("caching");
$rai = new RecursiveArrayIterator([[1]]);
p("rai");
$rci = new RecursiveCachingIterator($rai);
p("recursivecaching");
$ri = new RegexIterator($ai, '/1/');
p("regex");
$nri = new NoRewindIterator($ai);
p("norewind");
$inf = new InfiniteIterator($ai);
p("infinite");
class F extends FilterIterator
{
    public function accept(): bool { return true; }
}
$f = new F($ai);
p("filter");

$data = [1 => 'val1', [2 => 'val2', [3 => 'val3']], 4 => 'val4'];
$rii = new RecursiveIteratorIterator(new RecursiveArrayIterator($data));
foreach ($rii as $v) {
    p("rii " . $rii->key() . " " . spl_object_id($rii->getInnerIterator()));
}
p("after");
"#,
        r#"arrayiterator 2
iteratoriterator 4
appenditerator 7
append 9
limit 11
caching 13
rai 14
recursivecaching 16
regex 18
norewind 20
infinite 22
filter 24
rii 1 25 28
rii 2 28 30
rii 3 30 32
rii 4 25 29
after 27
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn iterator_to_array_nonscalar_keys() {
    super::assert_php(
        r#"<?php
// iterator_to_array() stores keys through symtable_update: a float key
// loses precision (deprecation) and a null key becomes "" (deprecation)
// before the array key is rejected.
function gen()
{
    yield "foo" => 0;
    yield 1 => 1;
    yield 2.5 => 2;
    yield null => 3;
    yield [] => 4;
    yield new stdClass => 5;
}
try {
    var_dump(iterator_to_array(gen()));
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
"#,
        r#"
Deprecated: Implicit conversion from float 2.5 to int loses precision in /case.php on line 15

Deprecated: Using null as an array offset is deprecated, use an empty string instead in /case.php on line 15
Cannot access offset of type array on array
"#.as_bytes(),
        0,
    );
}

#[test]
fn lazy_proxy_store() {
    super::assert_php(
        r#"<?php
// spl_array_get_hash_table_ptr runs lazy_object_init() on an uninitialized
// lazy proxy backing store, so the first element access realizes it. The
// debug view and the getFlags/getIteratorClass accessors never reach the hash
// table, so they leave the proxy uninitialized.
class C {
    public int $a = 1;
}
$r = new ReflectionClass(C::class);
$make = function () use ($r) {
    return $r->newLazyProxy(function ($o) {
        echo "init\n";
        return new C;
    });
};

$p = $make();
$ao = new ArrayObject($p);
var_dump($ao);          // debug: proxy stays uninitialized
var_dump($ao['a']);     // store access: initialized
var_dump($ao);

$q = $make();
$it = new ArrayIterator($q);
var_dump($it->count()); // count() goes through get_hash_table
var_dump($q->a);

$s = $make();
$cast = new ArrayObject($s);
$arr = (array) $cast;   // ARRAY_CAST duplicates the store
var_dump(count($arr));
"#,
        r#"
Deprecated: ArrayObject::__construct(): Using an object as a backing array for ArrayObject is deprecated, as it allows violating class constraints and invariants in /case.php on line 18
object(ArrayObject)#5 (1) {
  ["storage":"ArrayObject":private]=>
  lazy proxy object(C)#4 (0) {
    ["a"]=>
    uninitialized(int)
  }
}
init
int(1)
object(ArrayObject)#5 (1) {
  ["storage":"ArrayObject":private]=>
  lazy proxy object(C)#4 (1) {
    ["instance"]=>
    object(C)#6 (1) {
      ["a"]=>
      int(1)
    }
  }
}

Deprecated: ArrayIterator::__construct(): Using an object as a backing array for ArrayIterator is deprecated, as it allows violating class constraints and invariants in /case.php on line 24
init
int(1)
int(1)

Deprecated: ArrayObject::__construct(): Using an object as a backing array for ArrayObject is deprecated, as it allows violating class constraints and invariants in /case.php on line 29
init
int(1)
"#.as_bytes(),
        0,
    );
}

#[test]
fn norewind_inner_current_cache() {
    super::assert_php(
        r#"<?php
// user_it_get_current_data caches the inner iterator's current() value
// until the next rewind()/next(), so NoRewindIterator::current() does not run
// it twice for the same position.
class ArrayIteratorEx extends ArrayIterator
{
    function rewind(): void { echo __METHOD__, "\n"; parent::rewind(); }
    function valid(): bool { echo __METHOD__, "\n"; return parent::valid(); }
    function current(): mixed { echo __METHOD__, "\n"; return parent::current(); }
    function key(): string|int|null { echo __METHOD__, "\n"; return parent::key(); }
    function next(): void { echo __METHOD__, "\n"; parent::next(); }
}

$it = new NoRewindIterator(new ArrayIteratorEx(range(0, 2)));
foreach ($it as $v) {
    var_dump($v);
    if ($v > 0) {
        break;
    }
}
foreach ($it as $v) {
    var_dump($v);
}

// a seek() also invalidates the cached value (user_it_invalidate_current)
class SeekableEx extends ArrayIterator implements SeekableIterator
{
    function seek($i): void { echo __METHOD__, "($i)\n"; $this->i = $i; }
    function current(): mixed { echo __METHOD__, "\n"; return parent::current(); }
}

$l = new LimitIterator(new SeekableEx([1, 2, 3, 4]));
foreach ([1, 2, 3] as $i) {
    $l->seek($i);
    echo $l->current(), "\n";
}
"#,
        r#"ArrayIteratorEx::valid
ArrayIteratorEx::current
int(0)
ArrayIteratorEx::next
ArrayIteratorEx::valid
ArrayIteratorEx::current
int(1)
ArrayIteratorEx::valid
int(1)
ArrayIteratorEx::next
ArrayIteratorEx::valid
ArrayIteratorEx::current
int(2)
ArrayIteratorEx::next
ArrayIteratorEx::valid
SeekableEx::seek(1)

Deprecated: Creation of dynamic property SeekableEx::$i is deprecated in /case.php on line 28
SeekableEx::current
1
SeekableEx::seek(2)
SeekableEx::current
1
SeekableEx::seek(3)
SeekableEx::current
1
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn object_storage() {
    super::assert_php(
        r#"<?php
// SplObjectStorage: attach/contains/count/iteration/debug info.
$a = new stdClass();
$b = new stdClass();
$c = new stdClass();

$s = new SplObjectStorage();
$s->attach($a, 'A');
$s[$b] = 'B';
$s->offsetSet($c);

var_dump(count($s), $s->count());
var_dump($s->contains($a), $s->offsetExists($b), isset($s[$c]));
var_dump($s->offsetGet($a), $s->offsetGet($c));

// attaching again keeps position, replaces info
$s->attach($a, 'A2');
var_dump($s->offsetGet($a));

foreach ($s as $k => $obj) {
    echo $k, ' => ', $s->getInfo(), "\n";
}

$s->rewind();
var_dump($s->key(), $s->valid());
$s->next();
var_dump($s->key(), $s->current() === $b);
$s->seek(2);
var_dump($s->key(), $s->current() === $c);
try {
    $s->seek(3);
} catch (OutOfBoundsException $e) {
    echo $e->getMessage(), "\n";
}
try {
    $s->offsetGet(new stdClass());
} catch (UnexpectedValueException $e) {
    echo $e->getMessage(), "\n";
}

$s->detach($b);
var_dump(count($s), $s->contains($b));
unset($s[$a]);
var_dump(count($s));

$s->rewind();
$s->next();
try {
    $s->current();
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}

var_dump($s->getHash($a) === $s->getHash($a));

$t = new SplObjectStorage();
$t->attach($a, 1);
$t->attach($b, 2);
$u = new SplObjectStorage();
$u->attach($b, 9);
$u->attach($c, 3);
var_dump($t->addAll($u), count($t));
var_dump($t->offsetGet($b));
var_dump($t->removeAll($u), count($t));
$t->removeAllExcept($u);
var_dump(count($t));

// clone copies the elements, not the cursor
$t = new SplObjectStorage();
$t[$a] = 1;
$t[$b] = 2;
$v = clone $t;
var_dump(count($v), $v[$a], $v[$b]);
$t->detach($a);
var_dump(count($t), count($v));
"#,
        b"\nDeprecated: Method SplObjectStorage::attach() is deprecated since 8.5, use method SplObjectStorage::offsetSet() instead in /case.php on line 8\nint(3)\nint(3)\n\nDeprecated: Method SplObjectStorage::contains() is deprecated since 8.5, use method SplObjectStorage::offsetExists() instead in /case.php on line 13\nbool(true)\nbool(true)\nbool(true)\nstring(1) \"A\"\nNULL\n\nDeprecated: Method SplObjectStorage::attach() is deprecated since 8.5, use method SplObjectStorage::offsetSet() instead in /case.php on line 17\nstring(2) \"A2\"\n0 => A2\n1 => B\n2 => \nint(0)\nbool(true)\nint(1)\nbool(true)\nint(2)\nbool(true)\nSeek position 3 is out of range\nObject not found\n\nDeprecated: Method SplObjectStorage::detach() is deprecated since 8.5, use method SplObjectStorage::offsetUnset() instead in /case.php on line 41\n\nDeprecated: Method SplObjectStorage::contains() is deprecated since 8.5, use method SplObjectStorage::offsetExists() instead in /case.php on line 42\nint(2)\nbool(false)\nint(1)\nCalled current() on invalid iterator\nbool(true)\n\nDeprecated: Method SplObjectStorage::attach() is deprecated since 8.5, use method SplObjectStorage::offsetSet() instead in /case.php on line 57\n\nDeprecated: Method SplObjectStorage::attach() is deprecated since 8.5, use method SplObjectStorage::offsetSet() instead in /case.php on line 58\n\nDeprecated: Method SplObjectStorage::attach() is deprecated since 8.5, use method SplObjectStorage::offsetSet() instead in /case.php on line 60\n\nDeprecated: Method SplObjectStorage::attach() is deprecated since 8.5, use method SplObjectStorage::offsetSet() instead in /case.php on line 61\nint(3)\nint(3)\nint(9)\nint(1)\nint(1)\nint(0)\nint(2)\nint(1)\nint(2)\n\nDeprecated: Method SplObjectStorage::detach() is deprecated since 8.5, use method SplObjectStorage::offsetUnset() instead in /case.php on line 74\nint(1)\nint(2)\n",
        0,
    );
}

#[test]
fn object_vars_purpose() {
    super::assert_php(
        r#"<?php
// spl_fixedarray_object_get_properties_for drops the elements only for
// PROP_PURPOSE_GET_OBJECT_VARS; spl_array_get_properties_for hands back
// the backing store only for ARRAY_CAST/VAR_EXPORT/JSON. Everything else falls
// through to std_get_properties_for.
$ao = new ArrayObject(['x' => 1]);
$ao->foo = 2;
var_dump(get_object_vars($ao));
var_dump(count(get_object_vars($ao)));
var_dump((array) $ao);
var_dump(json_encode($ao));

$f = new SplFixedArray(2);
$f[0] = 'a';
var_dump(get_object_vars($f));
var_dump((array) $f);

class Sub extends ArrayObject {}
$s = new Sub(['y' => 3]);
$s->bar = 4;
var_dump(get_object_vars($s));

class FSub extends SplFixedArray {}
$g = new FSub(1);
$g[0] = 'z';
var_dump(get_object_vars($g));
"#,
        r#"
Deprecated: Creation of dynamic property ArrayObject::$foo is deprecated in /case.php on line 7
array(1) {
  ["foo"]=>
  int(2)
}
int(1)
array(1) {
  ["x"]=>
  int(1)
}
string(7) "{"x":1}"
array(0) {
}
array(2) {
  [0]=>
  string(1) "a"
  [1]=>
  NULL
}

Deprecated: Creation of dynamic property Sub::$bar is deprecated in /case.php on line 20
array(1) {
  ["bar"]=>
  int(4)
}
array(0) {
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn parent_iterator_alias() {
    super::assert_php(
        r#"<?php
// ParentIterator::accept is an @implementation-alias onto
// RecursiveFilterIterator::hasChildren. Resolving that alias by bare method
// name used to bind RecursiveArrayIterator::hasChildren instead, so accept()
// answered about its own cursor rather than the inner iterator's.
class Trivial extends ParentIterator {
    public function accept(): bool { return true; }
}
$it = new RecursiveArrayIterator([[1, 2], 3]);
$p = new Trivial($it);
$p->rewind();
var_dump($p->hasChildren(), $p->getInnerIterator()->hasChildren());

$q = new ParentIterator(new RecursiveArrayIterator([[1, 2], 3]));
$q->rewind();
var_dump($q->accept(), $q->valid());
"#,
        b"bool(true)\nbool(true)\nbool(true)\nbool(true)\n",
        0,
    );
}

#[test]
fn pqueue() {
    super::assert_php(
        r#"<?php
// SplPriorityQueue: extract flags, top/extract, compare, and the serialized
// state shape.
$q = new SplPriorityQueue();
$q->insert('low', 1);
$q->insert('high', 9);
$q->insert('mid', 5);
echo $q->getExtractFlags(), "\n";
var_dump($q->top(), $q->extract());

foreach ([SplPriorityQueue::EXTR_DATA, SplPriorityQueue::EXTR_PRIORITY, SplPriorityQueue::EXTR_BOTH] as $f) {
    $c = clone $q;
    echo $c->setExtractFlags($f), "\n";
    var_dump($c->top());
    var_dump($c->extract());
}

try {
    (new SplPriorityQueue())->setExtractFlags(0);
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}

// only the three low bits survive the mask
$m = new SplPriorityQueue();
var_dump($m->setExtractFlags(4), $m->getExtractFlags());
var_dump($m->setExtractFlags(0x1F), $m->getExtractFlags());

// priorities of mixed types compare like `<=>`
$t = new SplPriorityQueue();
$t->setExtractFlags(SplPriorityQueue::EXTR_PRIORITY);
foreach ([1, "2", 1.5, null, true, "abc"] as $p) {
    $t->insert('d', $p);
}
while (!$t->isEmpty()) {
    var_dump($t->extract());
}

// subclass compare() receives priorities, not data
class ReverseQueue extends SplPriorityQueue
{
    public function compare(mixed $a, mixed $b): int
    {
        return $b <=> $a;
    }
}
$r = new ReverseQueue();
foreach (['a' => 1, 'b' => 3, 'c' => 2] as $data => $prio) {
    $r->insert($data, $prio);
}
while (!$r->isEmpty()) {
    echo $r->extract();
}
echo "\n";

// serialize round-trips the flags and the heap contents
$s = new SplPriorityQueue();
$s->setExtractFlags(SplPriorityQueue::EXTR_BOTH);
$s->insert('x', 7);
$s->insert('y', 3);
$ser = serialize($s);
echo $ser, "\n";
$u = unserialize($ser);
echo $u->getExtractFlags(), "\n";
var_dump($u->extract(), $u->extract());
"#,
        r#"1
string(4) "high"
string(4) "high"
1
string(3) "mid"
string(3) "mid"
2
int(5)
int(5)
3
array(2) {
  ["data"]=>
  string(3) "mid"
  ["priority"]=>
  int(5)
}
array(2) {
  ["data"]=>
  string(3) "mid"
  ["priority"]=>
  int(5)
}
Must specify at least one extract flag

Fatal error: Uncaught RuntimeException: Must specify at least one extract flag in /case.php:26
Stack trace:
#0 /case.php(26): SplPriorityQueue->setExtractFlags(4)
#1 {main}
  thrown in /case.php on line 26
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn recursive_it_ctor_arg_types() {
    super::assert_php(
        r#"<?php
// RecursiveIteratorIterator / RecursiveTreeIterator take any object (ZPP "o")
// and RecursiveTreeIterator hands it to RecursiveCachingIterator, which wants
// a RecursiveIterator; the reported errors name those internal classes.
foreach (['RecursiveIteratorIterator', 'RecursiveTreeIterator', 'RecursiveCachingIterator'] as $c) {
    foreach ([new ArrayIterator([]), 5, null, new stdClass] as $arg) {
        try {
            new $c($arg);
            echo "$c ok\n";
        } catch (Throwable $e) {
            echo get_class($e), ": ", $e->getMessage(), "\n";
        }
    }
}
"#,
        r#"InvalidArgumentException: An instance of RecursiveIterator or IteratorAggregate creating it is required
TypeError: RecursiveIteratorIterator::__construct(): Argument #1 ($iterator) must be of type object, int given
TypeError: RecursiveIteratorIterator::__construct(): Argument #1 ($iterator) must be of type object, null given
InvalidArgumentException: An instance of RecursiveIterator or IteratorAggregate creating it is required
TypeError: RecursiveCachingIterator::__construct(): Argument #1 ($iterator) must be of type RecursiveIterator, ArrayIterator given
TypeError: RecursiveTreeIterator::__construct(): Argument #1 ($iterator) must be of type object, int given
TypeError: RecursiveTreeIterator::__construct(): Argument #1 ($iterator) must be of type object, null given
TypeError: RecursiveCachingIterator::__construct(): Argument #1 ($iterator) must be of type RecursiveIterator, stdClass given
TypeError: RecursiveCachingIterator::__construct(): Argument #1 ($iterator) must be of type RecursiveIterator, ArrayIterator given
TypeError: RecursiveCachingIterator::__construct(): Argument #1 ($iterator) must be of type RecursiveIterator, int given
TypeError: RecursiveCachingIterator::__construct(): Argument #1 ($iterator) must be of type RecursiveIterator, null given
TypeError: RecursiveCachingIterator::__construct(): Argument #1 ($iterator) must be of type RecursiveIterator, stdClass given
"#.as_bytes(),
        0,
    );
}

#[test]
fn recursive_iterator_classes() {
    super::assert_php(
        r#"<?php
// A covariant return type can name the class being linked. Check that signature
// validation does not try to declare that class a second time.
foreach ([
    'RecursiveArrayIterator',
    'RecursiveCachingIterator',
    'RecursiveCallbackFilterIterator',
    'RecursiveDirectoryIterator',
    'RecursiveRegexIterator',
] as $c) {
    var_dump(class_exists($c));
}

// A userland subclass returning its own type is legal covariance.
class Cov extends ArrayIterator implements RecursiveIterator
{
    public function hasChildren(): bool { return false; }
    public function getChildren(): ?Cov { return null; }
}
var_dump(class_exists('Cov'));

// self/parent/static stay symbolic and resolve against the declaring class.
class SelfCov implements RecursiveIterator
{
    public function hasChildren(): bool { return false; }
    public function getChildren(): ?self { return null; }
    public function current(): mixed { return null; }
    public function next(): void {}
    public function key(): mixed { return null; }
    public function valid(): bool { return true; }
    public function rewind(): void {}
}
var_dump(class_exists('SelfCov'));

// Genuinely incompatible overrides against a userland prototype still fatal.
class Incompat implements RecursiveIterator
{
    public function hasChildren(): bool { return false; }
    public function getChildren(): ?stdClass { return null; }
    public function current(): mixed { return null; }
    public function next(): void {}
    public function key(): mixed { return null; }
    public function valid(): bool { return true; }
    public function rewind(): void {}
}
echo "unreachable\n";
"#,
        r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)

Deprecated: Return type of Incompat::getChildren(): ?stdClass should either be compatible with RecursiveIterator::getChildren(): ?RecursiveIterator, or the #[\ReturnTypeWillChange] attribute should be used to temporarily suppress the notice in /case.php on line 39
unreachable
"#.as_bytes(),
        0,
    );
}

#[test]
fn reflection_parameter_dump_getconstructor() {
    super::assert_php(
        r#"<?php
// ReflectionParameter's debug view is a single "name" member, isOptional()
// counts later optional/variadic parameters, and ReflectionClass exposes
// getConstructor().
$m = new ReflectionMethod('SplFileObject', 'fputcsv');
var_dump($m->getParameters());
$c = (new ReflectionClass('ArrayObject'))->getConstructor();
var_dump($c->getParameters()[0]->isOptional());
var_dump((new ReflectionClass('ArrayObject'))->getConstructor()->getName());
var_dump((new ReflectionClass('stdClass'))->getConstructor());
"#,
        r#"array(5) {
  [0]=>
  object(ReflectionParameter)#2 (1) {
    ["name"]=>
    string(6) "fields"
  }
  [1]=>
  object(ReflectionParameter)#3 (1) {
    ["name"]=>
    string(9) "separator"
  }
  [2]=>
  object(ReflectionParameter)#4 (1) {
    ["name"]=>
    string(9) "enclosure"
  }
  [3]=>
  object(ReflectionParameter)#5 (1) {
    ["name"]=>
    string(6) "escape"
  }
  [4]=>
  object(ReflectionParameter)#6 (1) {
    ["name"]=>
    string(3) "eol"
  }
}
bool(true)
string(11) "__construct"
NULL
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn rii_endchildren_reentrant_rewind() {
    super::assert_php(
        r#"<?php
// RecursiveIteratorIterator: an endChildren() that re-enters rewind() must
// not have its level popped twice (bug69970).
$count = 2;
class R extends RecursiveIteratorIterator {
    function rewind(): void { echo "dummy\n"; }
    function endChildren(): void {
        global $count;
        echo "EC", $this->getDepth(), "\n";
        if (--$count > 0) { echo "parent rewind\n"; parent::rewind(); echo "after parent\n"; }
    }
}
$arr = ["a", ["ba", ["bba", "bbb"]]];
$rit = new R(new RecursiveArrayIterator($arr));
foreach ($rit as $k => $v) { echo ($rit->getDepth()) . "$k=>$v\n"; }
"#,
        r#"dummy
00=>a
00=>a
10=>ba
20=>bba
21=>bbb
EC2
parent rewind
EC1
EC0
after parent
10=>ba
20=>bba
21=>bbb
EC2
EC1
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn rii_iterator_trace() {
    super::assert_php(
        r#"<?php
// implement_iterator keeps RecursiveIteratorIterator's C-level iterator
// while the subclass declares none of the Iterator methods, and foreach calls
// that iterator without a call frame. Declaring one switches the class to
// user_it_get_iterator, which calls every method through the table, so
// the inherited internal ones show up as an [internal function] frame.
class NoOverrides extends RecursiveIteratorIterator
{
    public function endchildren(): void { throw new Exception("no overrides"); }
}

class OverridesCurrent extends RecursiveIteratorIterator
{
    public function endchildren(): void { throw new Exception("overrides current"); }
    public function current(): mixed { return parent::current(); }
}

$rai = new RecursiveArrayIterator([[1, 2]]);
foreach ([new NoOverrides($rai), new OverridesCurrent($rai)] as $it) {
    try {
        foreach ($it as $v) {
            echo $v, "\n";
        }
    } catch (Exception $e) {
        echo $e->getMessage(), "\n", $e->getTraceAsString(), "\n";
    }
}
"#,
        r#"1
2
no overrides
#0 /case.php(21): NoOverrides->endchildren()
#1 {main}
1
2
overrides current
#0 [internal function]: OverridesCurrent->endchildren()
#1 /case.php(21): RecursiveIteratorIterator->next()
#2 {main}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn spl_autoload_self_and_live_list() {
    super::assert_php(
        r#"<?php
// The `callable` ZPP check is the only conversion of the loader (so the
// "self" deprecation appears once), and autoloading walks the live loader
// list: a loader may register another one that runs for the same class.
class first
{
    public static function init()
    {
        spl_autoload_register(array('self', 'load'));
    }
    public static function load($class)
    {
    }
}
class second
{
    public static function init()
    {
        spl_autoload_register(array('self', 'load'));
    }
    public static function load($class)
    {
    }
}
first::init();
second::init();
var_dump(spl_autoload_functions());

spl_autoload_register(function ($name) {});
function inner_autoload($name)
{
    if ($name == 'A') {
        class A
        {
            function __construct()
            {
                echo "okey, ";
            }
        }
    } else {
        class B
        {
            function __construct()
            {
                die("error");
            }
        }
    }
}
spl_autoload_register(function ($name) {
    if ($name == 'A') {
        spl_autoload_register("inner_autoload");
    } else {
        spl_autoload_unregister("inner_autoload");
    }
});
$c = new A();
try {
    $c = new B();
} catch (Error $e) {
    echo "done\n";
}
"#,
        r#"
Deprecated: Use of "self" in callables is deprecated in /case.php on line 9

Deprecated: Use of "self" in callables is deprecated in /case.php on line 19
array(2) {
  [0]=>
  array(2) {
    [0]=>
    string(5) "first"
    [1]=>
    string(4) "load"
  }
  [1]=>
  array(2) {
    [0]=>
    string(6) "second"
    [1]=>
    string(4) "load"
  }
}
okey, done
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn spl_file_object_dtor_stream() {
    super::assert_php(
        r#"<?php
// `spl_filesystem_object_destroy_object` is the `dtor_obj` handler of every
// spl_directory class: it runs the user __destruct first, then closes the
// stream, so a method call from a later shutdown destructor sees no stream
// (bug79710). A user output handler that throws while the shutdown flush runs
// has no execute data either, so the exception is uncaught and nothing else
// is written (bug77751).
class Target
{
    public $sfo;
    public function __construct($sfo) { $this->sfo = $sfo; }
    public function __destruct()
    {
        echo "target dtor\n";
        var_dump($this->sfo->flock(2));
    }
}

class Run
{
    static $sfo;
    static $foo;
    public static function main()
    {
        Run::$sfo = new SplTempFileObject();
        Run::$foo = new Target(Run::$sfo);
    }
}

Run::main();

$logfile = new SplTempFileObject();
ob_start(function ($buffer) use ($logfile) {
    $logfile->fwrite($buffer);
    return "";
});
echo "buffered\n";
"#,
        b"",
        255,
    );
}

#[test]
fn spl_object_storage_cursor_regression() {
    super::assert_php(
        r#"<?php
class CursorObject { function __construct(public string $id) {} }
$s = new SplObjectStorage;
$a = new CursorObject('a'); $b = new CursorObject('b'); $c = new CursorObject('c');
$s->attach($a, 'A'); $s->attach($b, 'B'); $s->attach($c, 'C');
$s->rewind(); $s->next(); $s->detach($b); $s->attach(new CursorObject('d'), 'D');
$out = [];
while ($s->valid()) { $out[] = [$s->key()->id, $s->getInfo()]; $s->next(); }
var_dump($out);
$s->rewind(); $s->removeAll($s); var_dump($s->count());
?>
"#,
        r#"
Deprecated: Method SplObjectStorage::attach() is deprecated since 8.5, use method SplObjectStorage::offsetSet() instead in /case.php on line 5

Deprecated: Method SplObjectStorage::attach() is deprecated since 8.5, use method SplObjectStorage::offsetSet() instead in /case.php on line 5

Deprecated: Method SplObjectStorage::attach() is deprecated since 8.5, use method SplObjectStorage::offsetSet() instead in /case.php on line 5

Deprecated: Method SplObjectStorage::detach() is deprecated since 8.5, use method SplObjectStorage::offsetUnset() instead in /case.php on line 6

Deprecated: Method SplObjectStorage::attach() is deprecated since 8.5, use method SplObjectStorage::offsetSet() instead in /case.php on line 6

Warning: Attempt to read property "id" on int in /case.php on line 8

Warning: Attempt to read property "id" on int in /case.php on line 8

Warning: Attempt to read property "id" on int in /case.php on line 8
array(3) {
  [0]=>
  array(2) {
    [0]=>
    NULL
    [1]=>
    string(1) "A"
  }
  [1]=>
  array(2) {
    [0]=>
    NULL
    [1]=>
    string(1) "C"
  }
  [2]=>
  array(2) {
    [0]=>
    NULL
    [1]=>
    string(1) "D"
  }
}
int(0)
"#.as_bytes(),
        0,
    );
}

#[test]
fn spl_object_storage_reentrant() {
    super::assert_php(
        r#"<?php
// `addAll` and `removeAllExcept` use SPL_SAFE_HASH_FOREACH_PTR, an index walk
// over the bucket array, so entries a re-entrant getHash() appends to the
// walked storage are visited too. A throwing getHash() counts as "contained"
// (spl_object_storage_contains).
class Grow extends SplObjectStorage
{
    public static int $calls = 0;
    public function getHash($obj): string
    {
        global $victim;
        if (self::$calls++ < 2) {
            $victim[new stdClass()] = null;
            $victim[new stdClass()] = null;
        }
        return spl_object_hash($obj);
    }
}

$victim = new SplObjectStorage();
$other = new Grow();
for ($i = 0; $i < 2; $i++) {
    $o = new stdClass();
    $victim[$o] = null;
    $other[$o] = null;
}
echo count($victim), "\n";
var_dump($victim->removeAllExcept($other));
echo count($victim), "\n";

// getHash() on the destination may append to the source being walked
class Feed extends SplObjectStorage
{
    public static int $calls = 0;
    public function getHash($obj): string
    {
        global $src;
        if (self::$calls++ < 2) {
            $src[new stdClass()] = 'late';
        }
        return spl_object_hash($obj);
    }
}
$src = new SplObjectStorage();
for ($i = 0; $i < 2; $i++) {
    $src[new stdClass()] = null;
}
$dst = new Feed();
var_dump($dst->addAll($src));
echo count($src), " ", count($dst), "\n";
"#,
        b"6\nint(2)\n2\nint(4)\n4 4\n",
        0,
    );
}

#[test]
fn storage_and_interval_unserialize() {
    super::assert_php(
        r#"<?php
// SplObjectStorage::unserialize counts entries from the `x:` prefix. A
// negative count bails out before the ';' is consumed, so the reported offset
// is one byte before the cursor (spl_observer.c:928 `--p`).
try {
    var_dump(unserialize('C:16:"SplObjectStorage":25:{x:i:-9223372036854775808;}'));
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}

// DateInterval::__wakeup reads a member only when the value's type is at most
// IS_STRING. A `R:` entry leaves an IS_REFERENCE in the table, so the field
// keeps its -1 default rather than the referenced value.
$data = unserialize('a:2:{i:0;O:12:"DateInterval":1:{s:1:"y";R:1;}i:1;i:2;}');
var_dump($data[0]->y, $data[0]->m, $data[1]);
"#,
        b"Error at offset 24 of 25 bytes\nint(-1)\nint(-1)\nint(2)\n",
        0,
    );
}

#[test]
fn storage_reentrant_walk() {
    super::assert_php(
        super::shared::SPL_STORAGE_REENTRANT_WALK,
        r#"1/8/8 7 7 59 2:1,3:1,4:1
2/8/8 7 7 61 3:1,4:1,5:1
3/8/8 7 7 63 4:1,5:1,6:1
8/1/8 8 8 16 9:1,10:1,11:1
16/2/8 16 16 32 17:1,18:1,19:1
32/3/8 32 32 56 33:1,34:1,35:1
RuntimeException 2 1 original,added
removeAll existing,existing,missing 1
removeAll self remaining 0
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn storage_walk_observers() {
    super::assert_php(
        super::shared::SPL_STORAGE_WALK_OBSERVERS,
        b"2 1 c C\n0:a 1:c \nOutOfBoundsException\n0:a\n2 a A\n2 a A\ndifferent equal\n 1\nreleased a,c\nseek0 key=0 value=zero\nseek1 key=1 value=two\nseek2 key=2 value=four\nseek-back key=0 value=zero\n4 1 2 2\n0 1 2 2\n",
        0,
    );
}

#[test]
fn temp_file_eof() {
    super::assert_php(
        r#"<?php
// php_stream_temp propagates its inner memory stream's eof, php://memory does
// not: the same fgets sequence reports feof differently.
foreach (['php://temp', 'php://memory'] as $u) {
    $t = fopen($u, 'r+');
    fwrite($t, "a\nb\n");
    rewind($t);
    echo "$u\n";
    var_dump(fgets($t), feof($t));
    var_dump(fgets($t), feof($t));
    var_dump(fgets($t), feof($t));
}

// SplTempFileObject iteration stops one step earlier for the same reason
$file = new SplTempFileObject();
for ($i = 0; $i < 3; $i++) {
    $file->fwrite("line {$i}" . PHP_EOL);
}
$file->rewind();
while ($file->valid()) {
    echo $file->key(), ': ', $file->fgets();
}
"#,
        r#"php://temp
string(2) "a
"
bool(false)
string(2) "b
"
bool(true)
bool(false)
bool(true)
php://memory
string(2) "a
"
bool(false)
string(2) "b
"
bool(false)
bool(false)
bool(true)
0: line 0
1: line 1
2: line 2
"#
        .as_bytes(),
        0,
    );
}
