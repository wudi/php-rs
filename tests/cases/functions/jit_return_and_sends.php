<?php
declare(strict_types=1);

function snapshot(string $label, int $n): string {
    return $label . $n;
}
function counted(string $label, int $n): string {
    static $count = 0;
    ++$count;
    return $label . ($n + $count);
}
class Source {
    public string $label = 'plain';
    public function send($n): array {
        static $calls = 0;
        ++$calls;
        return [snapshot($this->label, $n + 1), counted($this->label, $n + 2)];
    }
}
class HookSource extends Source {
    public string $label = 'hook' {
        get { echo "get\n"; return $this->label; }
    }
}
function choose($row, $key, $n) {
    static $entries = 0;
    ++$entries;
    return snapshot($row[$key], $n + 1);
}
function readLabel($obj, $n) {
    static $entries = 0;
    ++$entries;
    return snapshot($obj->label, $n + 1);
}
function early($value, $skip) {
    if ($skip) return $value;
    $a = $value; $b = $a; $c = $b; $d = $c;
    $e = $d; $f = $e; $g = $f; $h = $g;
    $i = $h; $j = $i; $k = $j; $l = $k;
    $m = $l; $n = $m; $o = $n; $p = $o;
    return $p;
}
function nested($v, $skip) { return early($v, $skip); }
function discard($a, $b) { return 17; }
function callDiscard($v) { return discard($v, $v); }
class Last {
    public function __destruct() {
        echo "released\n";
        throw new RuntimeException('cleanup');
    }
}

$s = new Source;
for ($i = 0; $i < 180; ++$i) {
    $pair = $s->send($i);
    readLabel($s, $i);
    $text = choose(['a'], 0, $i);
    $copy = nested([$i], $i % 2);
    callDiscard($s);
}
var_dump($pair, $text, $copy, (new HookSource)->send(1));
$dynamic = new stdClass;
$dynamic->label = 'dynamic';
var_dump(readLabel($dynamic, 2), readLabel(new HookSource, 3));
$alias =& $s->label;
$alias = 'changed';
var_dump($s->send(4), choose(['07' => &$alias], '07', 6));
foreach ([['x'], [9]] as $row) {
    try { var_dump(choose($row, 0, 5)); }
    catch (TypeError $e) { echo "type\n"; }
}
set_error_handler(function ($level, $message) {
    throw new ErrorException($message);
});
try { choose([], -3, 1); }
catch (ErrorException $e) { echo $e->getMessage(), "\n"; }
restore_error_handler();

$o = new stdClass;
$weak = WeakReference::create($o);
$v = nested($o, false);
unset($o);
var_dump($weak->get() === $v);
unset($v);
gc_collect_cycles();
var_dump($weak->get());
try { var_dump(callDiscard(new Last)); }
catch (RuntimeException $e) { echo $e->getMessage(), "\n"; }
var_dump(callDiscard(1), nested('ok', true));
