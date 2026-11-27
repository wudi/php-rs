<?php
// Tier-8 JIT: cross-function inlining of string/rope builders, COW string param
// mutations, associative-array route classifiers, and Tier-4/5 builtin intrinsics
// inside hot OSR loops and JITted caller functions, including exact deopt semantics.

function make_key(string $ns, int $id, bool $flag): string {
    $tag = $flag ? 'even' : 'odd';
    return "{$ns}:{$id}:{$tag}";
}

function decorate(string $s, int $n): string {
    $s .= ":#";
    $s .= $n;
    return $s;
}

function pick_label(int $x): string {
    if ($x === 0) {
        return "zero";
    }
    if ($x > 0) {
        return "positive";
    }
    return "negative";
}

function classify_route(array $req): int {
    $method = $req['method'];
    $path = $req['path'];
    $auth = isset($req['auth']);
    $n = count($req);
    if ($method === 'GET' && str_starts_with($path, '/api/v1/')) {
        if (str_contains($path, 'admin')) {
            return $auth ? (100 + $n) : 403;
        }
        return 200 + strlen($path);
    }
    if (strcmp($method, 'POST') === 0 && str_ends_with($path, '/submit')) {
        return $auth ? 201 : 401;
    }
    return 404;
}

function helper_with_div(int $a, int $b): int {
    return intdiv($a, $b) + abs($a - $b);
}

function helper_ord_prefix(string $s): int {
    return ord($s) + strlen($s);
}

function helper_format_float(string $prefix, float $v): string {
    return $prefix . "=" . $v;
}

// 1. Hot OSR loop inlining make_key() + strlen() + COW isolation across multiple calls.
$total_len = 0;
$last_pair = '';
$orig = 'base';
for ($i = 0; $i < 200; $i++) {
    $a = make_key('cache', $i, ($i & 1) === 0);
    $b = make_key('item', $i + 1, ($i & 1) !== 0);
    $d = decorate($orig, $i);
    $lbl = pick_label(($i % 3) - 1);
    $a .= '!';
    $total_len += strlen($a) + strlen($b) + strlen($d) + strlen($lbl);
    if ($i === 199) {
        $last_pair = $a . '|' . $b . '|' . $d . '|' . $lbl . '|' . $orig;
    }
}
echo "loop1: len={$total_len} pair={$last_pair}\n";

// 2. Assoc-array route classifier inlined into BOTH an OSR loop and a JITted function.
function run_routes(array $req, int $iters): int {
    $acc = 0;
    for ($i = 0; $i < $iters; $i++) {
        $acc += classify_route($req);
    }
    return $acc;
}

$reqs = [
    ['method' => 'GET', 'path' => '/api/v1/users', 'auth' => 'tok'],
    ['method' => 'GET', 'path' => '/api/v1/admin/panel', 'auth' => 'tok'],
    ['method' => 'GET', 'path' => '/api/v1/admin/panel'],
    ['method' => 'POST', 'path' => '/forms/submit', 'auth' => 'tok'],
    ['method' => 'POST', 'path' => '/forms/submit'],
    ['method' => 'DELETE', 'path' => '/other'],
];
$route_scores = [];
foreach ($reqs as $r) {
    $route_scores[] = run_routes($r, 80);
}
echo "routes: " . implode(',', $route_scores) . "\n";

// 3. Function-level inlining of string helper + literals preserved across call boundary.
function build_entry(string $ns, int $id): string {
    $k = make_key($ns, $id, ($id % 2) === 0);
    $l = pick_label($id - 10);
    return "[{$k}=>{$l}]";
}
$entries = [];
for ($i = 0; $i < 40; $i++) {
    $e = build_entry('svc', $i);
    if ($i === 0 || $i === 10 || $i === 39) {
        $entries[] = $e;
    }
}
echo "entries: " . implode(' ', $entries) . "\n";

// 4. Deopt inside inlined helper: DivisionByZeroError with exact stack trace.
$sum = 0;
try {
    for ($i = 1; $i <= 60; $i++) {
        $div = ($i === 55) ? 0 : (($i % 7) + 1);
        $sum += helper_with_div($i * 10, $div);
    }
} catch (DivisionByZeroError $e) {
    echo "caught_div0: sum={$sum} msg=" . $e->getMessage() . "\n";
}

// 5. Deopt inside inlined helper: NAN float-to-string + ord() on multi-byte string.
$nan_out = '';
for ($i = 0; $i < 50; $i++) {
    $v = ($i === 45) ? NAN : ($i * 0.5);
    $s = helper_format_float('v', $v);
    if ($i === 44 || $i === 45 || $i === 46) {
        $nan_out .= $s . ';';
    }
}
echo "nan: {$nan_out}\n";

$ord_sum = 0;
for ($i = 0; $i < 50; $i++) {
    $ch = ($i === 45) ? 'AB' : 'A';
    $ord_sum += helper_ord_prefix($ch);
}
echo "ord_sum: {$ord_sum}\n";

// 6. Deopt inside inlined assoc-array helper on missing key.
$missing_acc = 0;
$good = ['method' => 'GET', 'path' => '/api/v1/ok'];
$bad = ['method' => 'GET'];
for ($i = 0; $i < 50; $i++) {
    $cur = ($i === 45) ? $bad : $good;
    $missing_acc += classify_route($cur);
}
echo "missing_acc: {$missing_acc}\n";
