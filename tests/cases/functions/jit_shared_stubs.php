<?php
// Force distinct storage and equal-length misses, including embedded NULs.
function classifyBytes($s) {
    return match ($s) {
        "x" => 1, "y\0" => 2, "y\xff" => 3, "ABC" => 4,
        "abcd" => 5, "abc\x80" => 6, "12345678" => 7,
        "1234567\0" => 8, default => 9,
    };
}
function compareBytes($s, $prefix) {
    return [classifyBytes($s), $s === "y\0", $s === "abc\x80",
        $s === "1234567\0", str_starts_with($s, $prefix), $s === $prefix];
}
$values = ["", "x", "y\0", "y\xff", "y!", "ABC", "abcd", "abc\x80",
    "12345678", "1234567\0", "1234567!", str_repeat("a", 64), str_repeat("a", 65)];
for ($pass = 0; $pass < 120; ++$pass) {
    foreach ($values as $i => $value) {
        $s = substr("-" . $value, 1);
        $result = compareBytes($s, substr($value . "!", 0, -1));
        if ($pass === 119) echo implode("", array_map("intval", $result)), "\n";
    }
}
var_dump(compareBytes("0", ""), compareBytes("a", "aa"), compareBytes("ab", "ac"));

class DispatchBase {
    public function tag($s) { return $s ? 3 : 1; }
    public function through($s) { return $this->tag($s) + self::twice($this->tag($s)); }
    public static function twice($n) { return $n * 2; }
}
class DispatchChild extends DispatchBase {
    public function tag($s) { return parent::tag($s) + 5; }
}
function invokeThrough($o, $s) { return $o->through($s); }
function consumeTruth($s) { return trim($s, "-") ? 11 : 0; }
function longCleanup($o, $s, $a, $b, $c, $d, $e, $f, $g) {
    $copy = $s;
    if (!$s) return $a;
    return invokeThrough($o, $copy) + consumeTruth($copy) + $g;
}
$base = new DispatchBase;
$child = new DispatchChild;
$sum = 0;
for ($i = 0; $i < 300; ++$i) {
    $o = $i < 150 ? $base : $child;
    $s = ["", "0", "-0-", "-x-", "longer"][$i % 5];
    $sum += invokeThrough($o, $s);
    $sum += longCleanup($o, $s, 1, $s, $o, [], $s, $o, 7);
}
echo $sum, "\n";

// The destination tag check must preserve both words of the incoming value.
class AssignedValue {
    public static int $released = 0;
    public function __construct(public int $id) {}
    public function __destruct() { ++self::$released; }
}
function replaceValues() {
    $total = 0;
    for ($i = 0; $i < 200; ++$i) {
        $current = new AssignedValue($i);
        $copy = $current;
        $total += $copy->id;
    }
    return $total;
}
var_dump(replaceValues(), AssignedValue::$released);
