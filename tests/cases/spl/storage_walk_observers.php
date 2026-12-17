<?php
// Cursor and observer behavior when entries are removed from the middle.
class Watched
{
    public function __construct(public string $name, private array &$log) {}
    public function __destruct() { $this->log[] = $this->name; }
}

$destroyed = [];
$a = new Watched('a', $destroyed);
$b = new Watched('b', $destroyed);
$c = new Watched('c', $destroyed);
$s = new SplObjectStorage();
$s[$a] = 'A';
$s[$b] = 'B';
$s[$c] = 'C';
$s->rewind();
$s->next();
unset($s[$b]);
echo count($s), ' ', $s->key(), ' ', $s->current()->name, ' ', $s->getInfo(), "\n";
foreach ($s as $key => $object) echo "$key:$object->name ";
echo "\n";
$s->rewind();
try { $s->seek(2); } catch (Throwable $e) { echo get_class($e), "\n"; }
echo $s->key(), ':', $s->current()->name, "\n";
$copy = clone $s;
$copy->rewind();
echo count($copy), ' ', $copy->current()->name, ' ', $copy->getInfo(), "\n";
$roundtrip = unserialize(serialize($s));
$roundtrip->rewind();
echo count($roundtrip), ' ', $roundtrip->current()->name, ' ', $roundtrip->getInfo(), "\n";
echo ($s == $roundtrip ? 'equal' : 'different'), ' ', ($s == $copy ? 'equal' : 'different'), "\n";

$s->offsetUnset($a);
unset($a);
echo implode(',', $destroyed), ' ', count($s), "\n";
$weak = WeakReference::create($c);
$s->offsetUnset($c);
unset($object, $c, $s, $copy, $roundtrip);
echo $weak->get() === null ? 'released' : 'held', ' ', implode(',', $destroyed), "\n";

// seek() positions are logical entry numbers, even when removed entries
// leave holes in the backing storage.  Exercise forward and reverse seeks.
$seekStorage = new SplObjectStorage();
$seekObjects = [];
foreach (['zero', 'one', 'two', 'three', 'four'] as $name) {
    $seekObjects[$name] = new stdClass();
    $seekStorage[$seekObjects[$name]] = $name;
}
$seekStorage->offsetUnset($seekObjects['one']);
$seekStorage->offsetUnset($seekObjects['three']);
foreach ([0, 1, 2] as $position) {
    $seekStorage->seek($position);
    echo 'seek', $position, ' key=', $seekStorage->key(), ' value=', $seekStorage->getInfo(), "\n";
}
$seekStorage->seek(0);
echo 'seek-back key=', $seekStorage->key(), ' value=', $seekStorage->getInfo(), "\n";

class HashedStorage extends SplObjectStorage
{
    public function __construct(private string $hash) {}
    public function getHash($object): string { return $this->hash; }
}
foreach (['same', ''] as $hash) {
    $x = new stdClass();
    $y = new stdClass();
    $h = new HashedStorage($hash);
    $h[$x] = 1;
    $h[$y] = 2;
    $xValue = $h->offsetExists($x) ? $h[$x] : 'missing';
    $yValue = $h->offsetExists($y) ? $h[$y] : 'missing';
    echo strlen($hash), ' ', count($h), ' ', $xValue, ' ', $yValue, "\n";
}
