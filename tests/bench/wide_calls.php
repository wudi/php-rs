<?php
// iters: 250000
function classifyRow($tag, $values, $text, $a, $b, $c, $d, $e) {
    return match ($tag) {
        'full' => count($values) + strlen($text) + $a + $b + $c + $d + $e,
        'short' => strlen($text), default => 0,
    };
}
function rowScore($tag, $values, $text) {
    return classifyRow($tag, $values, $text, 1, 2, 3, 4, 5);
}
class WideScore {
    public function score($a, $b, $c, $d, $e) { return $a + $b + $c + $d + $e; }
    public static function total($a, $b, $c, $d, $e, $f) { return $a + $b + $c + $d + $e + $f; }
}
function measureWide($mode, $n) {
    $values = [7, 8, 9];
    $text = 'hello';
    $obj = new WideScore;
    $sum = 0;
    $start = hrtime(true);
    if ($mode === 'method') {
        for ($i = 0; $i < $n; ++$i) $sum += $obj->score($i, 2, 3, 4, 5);
        $expected = $n * ($n - 1) / 2 + 14 * $n;
    } elseif ($mode === 'static') {
        for ($i = 0; $i < $n; ++$i) $sum += WideScore::total($i, 2, 3, 4, 5, 6);
        $expected = $n * ($n - 1) / 2 + 20 * $n;
    } else {
        for ($i = 0; $i < $n; ++$i) $sum += rowScore('full', $values, $text);
        $expected = 23 * $n;
    }
    $elapsed = hrtime(true) - $start;
    if ($sum !== $expected) throw new LogicException("Unexpected sum $sum");
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'nested';
measureWide($mode, 800);
echo measureWide($mode, 250000), "\n";
