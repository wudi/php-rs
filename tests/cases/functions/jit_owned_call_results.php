<?php
declare(strict_types=1);

class OwnedResult {
    public function __construct(public mixed $value) {}
    public function read(int $index): mixed {
        if ($index < 0) throw new RuntimeException('negative');
        return $this->value;
    }
}
class HookResult extends OwnedResult {
    public mixed $value {
        get { echo "get\n"; return $this->value; }
        set { $this->value = $value; }
    }
}
#[AllowDynamicProperties]
class DynamicResult {
    public function read(int $index): mixed { return $this->value; }
}

function getValue($obj, $index) { return $obj->read($index); }
function forwardValue($obj, $index) { return getValue($obj, $index); }
function assignResults($obj, $index) {
    $first = $second = forwardValue($obj, $index);
    $copy = $first;
    $second = 'replaced';
    if (is_array($copy)) $copy[] = 'local';
    if (is_string($copy)) $copy .= '!';
    return [$first, $copy, $second];
}

$source = new OwnedResult(['shared']);
for ($i = 0; $i < 240; ++$i) {
    $source->value = $i % 2 ? ['shared'] : str_repeat('x', $i % 30);
    $result = assignResults($source, $i);
}
var_dump($result, $source->value, assignResults(new HookResult('hook'), 3));
$source->value = str_repeat('x', 19);
var_dump(assignResults($source, 0), $source->value);
$dynamic = new DynamicResult();
$dynamic->value = str_repeat('d', 18);
var_dump(assignResults($dynamic, 4));
foreach ([-1, '3'] as $bad) {
    try { assignResults($source, $bad); }
    catch (Throwable $e) { echo $e::class, ' ', $e->getTrace()[0]['function'], "\n"; }
}

unset($e);
$number = 10;
$source->value =& $number;
$result = assignResults($source, 1);
$number = 20;
var_dump($result, $source->value);
unset($source->value);
$source->value = fopen('php://memory', 'w+');
[$a, $b] = assignResults($source, 1);
fclose($a);
var_dump(is_resource($b), gettype($source->value));

// A reference to a typed property still needs its source checks.
class TypedTarget { public int $count = 0; }
function assignThrough(&$dest, $src) { $dest = $src; }
$target = new TypedTarget();
for ($i = 0; $i < 180; ++$i) assignThrough($target->count, $i);
try { assignThrough($target->count, 'bad'); }
catch (TypeError $e) { echo $e::class, "\n"; }
var_dump($target->count);

// The two returned aliases keep the cycle alive until both are released.
$cycle = new stdClass();
$cycle->self = $cycle;
$weak = WeakReference::create($cycle);
$source->value = $cycle;
[$a, $b] = assignResults($source, 1);
unset($cycle, $source, $a);
gc_collect_cycles();
var_dump($weak->get() === $b);
unset($b);
gc_collect_cycles();
var_dump($weak->get());

class DropResult {
    public function __destruct() { throw new Exception('released'); }
}
function replaceResult($value, $throw) {
    $old = $throw ? new DropResult() : 'old';
    try { $old = $value; }
    catch (Exception $e) { echo $e->getMessage(), "\n"; }
    return $old;
}
for ($i = 0; $i < 180; ++$i) replaceResult($i, false);
var_dump(replaceResult('installed', true));
