<?php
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
