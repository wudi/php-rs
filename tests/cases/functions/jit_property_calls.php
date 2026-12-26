<?php
// Exercise positional property sends, including a late switch to a reference
// parameter and a getter that must run exactly once.
class ArgumentsProbe {
    public int $number = 4;
    public int $reads = 0;
    public int $computed { get { ++$this->reads; return $this->number; } }
    public function apply($fn) { return $fn($this->number); }
    public function read($fn) { return $fn($this->computed); }
    public function combine($key, $value) {
        return self::format((string) $key, $value !== null ? (string) $value : null);
    }
    public static function format($key, $value) {
        return static::class . '/' . $key . '/' . ($value ?? 'null');
    }
    public static function keys($items) {
        return self::format('keys', implode('-', array_keys($items)));
    }
    public function invoke($fn, $items) {
        return $fn($this->number, array_keys($items), 'extra');
    }
}
class ChildProbe extends ArgumentsProbe {}
$probe = new ArgumentsProbe();
$child = new ChildProbe();
$copy = static fn($n) => $n + 1;
$bump = static function (&$n) { return ++$n; };
$join = static fn($n, $keys) => $n + count($keys);
$total = 0;
for ($i = 0; $i < 300; ++$i) {
    $total += $probe->apply($copy) + $probe->read($copy);
    $total += $probe->invoke($join, ['a' => 2, 'b' => 3]);
    $total += strlen($probe->combine($i, $i % 3 ? 'ok' : null));
    $last = ArgumentsProbe::keys(['a' => 1, 'b' => 2]);
}
var_dump($last, $total, $probe->reads, $probe->apply($bump), $probe->number);
$alias =& $probe->number;
$alias = 17;
var_dump($probe->apply($copy), $probe->apply($bump), $alias);
var_dump($child->combine(2, null), $child->combine(4, false));
var_dump($probe->combine(1, new class {
    public function __toString() { echo "conversion\n"; return 'done'; }
}));
unset($probe->number);
try { $probe->apply($copy); } catch (Error $e) { echo $e->getMessage(), "\n"; }
