<?php
// Tier-9 JIT: depth-2 nested helper inlining, packed-array push ($arr[] = $v),
// array_key_exists / key_exists, and array_sum intrinsics with exact PHP 8.5 deopts.

function make_key(string $ns, int $id, bool $flag): string {
    $tag = $flag ? 'even' : 'odd';
    return "{$ns}:{$id}:{$tag}";
}

function pick_label(int $x): string {
    if ($x === 0) {
        return "zero";
    }
    if ($x > 0) {
        return "pos";
    }
    return "neg";
}

function build_entry(string $ns, int $id): string {
    $k = make_key($ns, $id, ($id & 1) === 0);
    $l = pick_label(($id % 3) - 1);
    return "[{$k}=>{$l}]";
}

function inner_div(int $a, int $b): int {
    return intdiv($a, $b);
}

function outer_div(int $x, int $y): int {
    return inner_div($x * 2, $y) + 1;
}

function ping(int $n): int {
    return $n <= 0 ? 0 : pong($n - 1) + 1;
}

function pong(int $n): int {
    return $n <= 0 ? 0 : ping($n - 1) + 2;
}

function check_assoc(array $m, string $k): int {
    $s = 0;
    if (array_key_exists($k, $m)) {
        $s += 10;
    }
    if (key_exists('null_val', $m)) {
        $s += 100;
    }
    if (isset($m['null_val'])) {
        $s += 1000;
    }
    return $s;
}

// 1. Depth-2 nested inlining in hot OSR loop (caller -> build_entry -> make_key + pick_label).
$total_len = 0;
$sample = '';
for ($i = 0; $i < 200; $i++) {
    $e = build_entry('svc', $i);
    $total_len += strlen($e);
    if ($i === 0 || $i === 1 || $i === 199) {
        $sample .= $e . ';';
    }
}
echo "depth2: len={$total_len} sample={$sample}\n";

// 2. Depth-2 deopt safety (exact exception & trace from depth-2 callee).
$dsum = 0;
try {
    for ($i = 1; $i <= 60; $i++) {
        $d = ($i === 55) ? 0 : (($i % 5) + 1);
        $dsum += outer_div($i, $d);
    }
} catch (DivisionByZeroError $e) {
    $frames = array_map(fn($f) => $f['function'], $e->getTrace());
    echo "depth2_div0: dsum={$dsum} msg={$e->getMessage()} trace=" . implode('->', $frames) . "\n";
}

// 3. Mutual recursion safely rejected from infinite inlining.
$mrec = 0;
for ($i = 0; $i < 50; $i++) {
    $mrec += ping($i % 6);
}
echo "mrec: {$mrec}\n";

// 4. Packed-array push ($arr[] = $v) for int, float, bool + COW isolation + sparse deopt.
$ints = [];
$floats = [];
$bools = [];
for ($i = 0; $i < 120; $i++) {
    $ints[] = $i * 3;
    $floats[] = $i * 0.5;
    $bools[] = ($i & 1) === 0;
}
$snap = $ints;
for ($i = 0; $i < 80; $i++) {
    $ints[] = $i + 1000;
}
echo "push: ints=" . count($ints) . " snap=" . count($snap) . " sum_i=" . array_sum($ints) . " sum_f=" . array_sum($floats) . " b=" . ($bools[0] ? 1 : 0) . ($bools[1] ? 1 : 0) . "\n";

$sparse = [10 => 1];
for ($i = 0; $i < 60; $i++) {
    $sparse[] = $i;
}
echo "sparse: count=" . count($sparse) . " last=" . $sparse[69] . "\n";

// 5. array_key_exists / key_exists (null values, numeric strings, packed holes).
$map = ['a' => 1, 'null_val' => null, 12 => 'twelve'];
$keys = ['a', 'missing', '12', 'null_val'];
$kscore = 0;
for ($i = 0; $i < 100; $i++) {
    $k = $keys[$i & 3];
    $kscore += check_assoc($map, $k);
}
$packed = [10, 20, 30, 40, 50, 60];
unset($packed[3]);
$pexists = 0;
for ($i = 0; $i < 80; $i++) {
    if (array_key_exists($i % 8, $packed)) {
        $pexists++;
    }
}
echo "key_exists: kscore={$kscore} pexists={$pexists}\n";

// 6. array_sum (int, float, overflow-to-float deopt, empty-array int(0) deopt, hole skip).
$s_int = 0;
$s_flt = 0.0;
for ($i = 0; $i < 60; $i++) {
    $s_int += array_sum($packed);
    $s_flt += array_sum($floats);
}
echo "array_sum: int={$s_int} flt={$s_flt}\n";

$ovf_arr = [PHP_INT_MAX - 5, 10];
$ovf_res = 0;
for ($i = 0; $i < 40; $i++) {
    $cur = ($i === 38) ? $ovf_arr : $packed;
    $ovf_res = array_sum($cur);
}
var_dump($ovf_res);

$empty_flt = [];
for ($i = 0; $i < 40; $i++) {
    $cur = ($i === 38) ? $empty_flt : $floats;
    $r = array_sum($cur);
    if ($i === 38) {
        var_dump($r);
    }
}
