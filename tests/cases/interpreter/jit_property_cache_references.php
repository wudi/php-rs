<?php
declare(strict_types=1);

class NarrowRecord { public $value = 3; }
class WideRecord { public $a, $b, $c, $d, $e, $f, $value = 8; }
class TypedRecord { public int $value = 12; }
class HookRecord {
    public int $reads = 0;
    public int $value {
        get {
            if (++$this->reads === 2) throw new RuntimeException('read hook');
            return 40 + $this->reads;
        }
    }
}
class MagicRecord {
    public function __get($name) { echo "get $name\n"; return 17; }
}
class Reader {
    public static function read($item) { return [static::class, $item->value]; }
}
class DerivedReader extends Reader {}
function readField($item) { return $item->value; }
function readTemporary($items, $i) { return $items[$i]->value; }
function writer(&$slot) {
    return static function ($value) use (&$slot) { $slot = $value; };
}
function counter(&$slot) {
    return static function ($value) use (&$slot) { $slot = $value + 1; };
}

$items = [new NarrowRecord, new WideRecord, new TypedRecord];
$n = 0;
$write = writer($n);
$step = counter($n);
$sum = 0;
for ($i = 0; $i < 240; ++$i) {
    $index = $i % 3;
    $sum += readField($items[$index]) + readTemporary($items, $index);
    $sum += Reader::read($items[$index])[1];
    $write($i);
    $step($n);
    $sum += $n;
}
var_dump($sum, $n, DerivedReader::read($items[1]));
$items[2]->value =& $n;
try { $write(false); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
var_dump($n, readField($items[2]));
unset($items[2]->value);
try { var_dump(readField($items[2])); } catch (Error $e) { echo $e->getMessage(), "\n"; }
$write(false);
var_dump($n);
$alias =& $items[1]->value;
$alias = [1, 2];
$copy = readTemporary($items, 1);
$copy[] = 3;
var_dump($alias, $copy);

$hook = new HookRecord;
foreach ([$hook, $hook, new MagicRecord, (object) ['value' => 91], $hook] as $obj) {
    try { var_dump(readField($obj)); }
    catch (RuntimeException $e) { echo $e->getMessage(), "\n"; }
}
class Watched {
    public function __destruct() { echo "released\n"; }
}
$items[0]->value = new Watched;
$weak = WeakReference::create($items[0]->value);
$write(readField($items[0]));
$items[0]->value = null;
gc_collect_cycles();
var_dump($weak->get() !== null);
$write(42);
var_dump($weak->get(), $n);

// A temporary can be the last owner even when earlier calls read a shared object.
class LifetimeRecord {
    public function __construct(public int $value) {}
    public function __destruct() { echo "drop $this->value\n"; }
}
function temporaryField($create, $shared) {
    return ($create ? new LifetimeRecord(99) : $shared)->value;
}
$shared = new LifetimeRecord(13);
for ($i = 0; $i < 100; ++$i) temporaryField(false, $shared);
var_dump(temporaryField(true, $shared));
unset($shared);
