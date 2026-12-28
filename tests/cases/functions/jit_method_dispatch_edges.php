<?php
declare(strict_types=1);

class Reader {
    public function read(array $items, int|string $key) {
        return $items[$key] ?? 'absent';
    }
    public function forward(array $items, int|string $key) {
        return $this->read($items, $key);
    }
}
class CountedReader extends Reader {
    public function read(array $items, int|string $key) {
        static $calls = 0;
        ++$calls;
        if ($key === 'throw') throw new LogicException("call $calls");
        $items[] = $calls;
        return [$items[$key] ?? null, $items];
    }
}
class OffsetReader extends Reader {
    public function read(array $items, int|string $key, int $offset = 1) {
        return $items[$key + $offset] ?? false;
    }
}
class OtherReader {
    public function read(array $items) {
        return [func_num_args(), func_get_arg(1), $items];
    }
}
class MagicReader {
    public function __call($method, $args) {
        return [$method, $args[1]];
    }
}
class ReferenceReader {
    public function read(array &$items, $key) {
        return ++$items[$key];
    }
}

// Keep a real parent frame so that late receivers can use either calling mode.
function dispatchRead($reader, $items, $key) {
    static $calls = 0;
    ++$calls;
    $result = $reader->read($items, $key);
    return [$calls, $result, $items];
}
function forwardRead($reader, $items, $key) {
    return $reader->forward($items, $key);
}

$plain = new Reader;
$counted = new CountedReader;
$offset = new OffsetReader;
$items = [10, 20, 30];
for ($i = 0; $i < 160; ++$i) {
    dispatchRead($plain, $items, 1);
    forwardRead($plain, $items, 2);
}
foreach ([$offset, $counted, $plain, $counted] as $reader) {
    for ($i = 0; $i < 100; ++$i) {
        $a = dispatchRead($reader, $items, $i % 3);
        $b = forwardRead($reader, $items, $i % 3);
    }
    var_dump($a, $b);
}
$alias =& $items[2];
unset($items[1]);
foreach ([1, '2', -1, 99] as $key) var_dump(dispatchRead($plain, $items, $key));
$items['02'] = 'string';
$items[-1] = 'negative';
var_dump(dispatchRead($counted, $items, '02'), dispatchRead($plain, $items, -1));
var_dump(dispatchRead(new ReferenceReader, $items, 2), $alias, $items);
var_dump(dispatchRead(new OtherReader, $items, 'two'), dispatchRead(new MagicReader, [], 4));
foreach (['throw', 1.5] as $key) {
    try { dispatchRead($counted, $items, $key); }
    catch (LogicException $e) { echo $e->getMessage(), "\n"; }
    catch (TypeError $e) { echo get_class($e), "\n"; }
}
var_dump(dispatchRead($plain, $items, '2'));

// Cycle more classes than the secondary cache can hold. Replacing a
// framed target must invalidate its addresses along with the class tag.
$late = [
    new class extends Reader {}, new class extends CountedReader {},
    new class extends OffsetReader {}, new class extends CountedReader {},
    new class extends Reader {}, new class extends OffsetReader {},
    new class extends CountedReader {}, new class extends Reader {},
    new class extends CountedReader {}, new class extends OffsetReader {},
];
$total = 0;
for ($i = 0; $i < 500; ++$i) {
    [, $value] = dispatchRead($late[$i % count($late)], [3, 7], 0);
    $total += is_array($value) ? $value[1][2] : $value;
}
var_dump($total);

// The receiver comes from a temporary. A getter can change class, throw,
// or hand out the last owner of a result which survives the call.
class Source {
    public int $reads = 0;
    public object $reader {
        get {
            ++$this->reads;
            if ($this->reads === 201) throw new RuntimeException('getter');
            return $this->reads % 2 ? new Reader : new CountedReader;
        }
    }
}
function readProperty($source, $items) {
    return $source->reader->read($items, 0);
}
$source = new Source;
for ($i = 0; $i < 200; ++$i) $last = readProperty($source, $items);
try { readProperty($source, $items); }
catch (RuntimeException $e) { echo $e->getMessage(), "\n"; }
var_dump($source->reads, $last);
$dynamic = new stdClass;
$dynamic->reader = $plain;
$token = new stdClass;
$token->cycle = $token;
$weak = WeakReference::create($token);
$result = readProperty($dynamic, [$token]);
unset($token);
gc_collect_cycles();
var_dump($weak->get() === $result);
unset($result);
gc_collect_cycles();
var_dump($weak->get());

// Replace cache rows while a call still owns its input and return slot.
class SuspendingReader extends Reader {
    public function read(array $items, int|string $key) {
        $next = Fiber::suspend($items[$key]);
        return [$next, $items[$key], static::class];
    }
}
$fiber = new Fiber(fn() => dispatchRead(new SuspendingReader, $items, -1));
var_dump($fiber->start());
$items[-1] = 'changed';
foreach ($late as $reader) dispatchRead($reader, [3, 7], 0);
$fiber->resume('resumed');
var_dump($fiber->getReturn());
