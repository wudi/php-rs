<?php
// Differential parity test for Cranelift Tier-5 JIT:
// - Associative array literal-key reads (int, float, bool, string) & writes (+=)
// - isset($arr['key']) on associative arrays (present, null, missing)
// - String === / !==, truthiness ("", "0", "1", "false"), strcmp,
//   str_starts_with, str_ends_with, str_contains
// - String CV writeback across loop exit and clean deopt on shape/type change.

function score_request(array $req): float {
    if (!isset($req['active']) || !$req['active']) {
        return 0.0;
    }
    $path = $req['path'];
    if (!$path || !str_starts_with($path, '/api/')) {
        return -1.0;
    }
    $bonus = 0.0;
    if (str_contains($path, '/v2/') && str_ends_with($path, '.json')) {
        $bonus = 2.5;
    }
    if ($req['method'] === 'POST') {
        $bonus += 1.25;
    } elseif ($req['method'] !== 'GET') {
        return -2.0;
    }
    $cmp = strcmp($req['region'], 'us-east');
    $weight = ($cmp === 0) ? 1.0 : (($cmp < 0) ? 0.5 : 1.5);
    return ($req['price'] * $req['qty'] + $bonus) * $weight;
}

// Hot function calls (> FUNC_JIT_THRESHOLD = 16)
$req1 = [
    'active' => true,
    'path' => '/api/v2/orders.json',
    'method' => 'POST',
    'region' => 'us-east',
    'price' => 12.5,
    'qty' => 4,
];
$req2 = [
    'active' => true,
    'path' => '/api/v1/users',
    'method' => 'GET',
    'region' => 'eu-west',
    'price' => 8.0,
    'qty' => 3,
];
$req3 = [
    'active' => false,
    'path' => '/api/v2/ignored.json',
    'method' => 'GET',
    'region' => 'us-west',
    'price' => 99.0,
    'qty' => 1,
];
$req_null = [
    'active' => null,
    'path' => '/api/v2/null.json',
    'method' => 'GET',
    'region' => 'us-east',
    'price' => 1.0,
    'qty' => 1,
];

$sum = 0.0;
for ($i = 0; $i < 40; $i++) {
    $sum += score_request($req1);
    $sum += score_request($req2);
    $sum += score_request($req3);
}
echo "func_sum=" . $sum . "\n";
// Shape change / missing/null key must deopt cleanly and match php -n!
echo "null_score=" . score_request($req_null) . "\n";
echo "missing_score=" . score_request(['path' => '/api/x']) . "\n";
echo "str_price_deopt=" . score_request([
    'active' => true,
    'path' => '/api/v1/items',
    'method' => 'GET',
    'region' => 'us-east',
    'price' => 10, // int instead of float -> clean deopt!
    'qty' => 2,
]) . "\n";

// Hot OSR loop with associative array read/write, isset, string predicates, and CV string writeback
$state = [
    'active' => true,
    'hits' => 0,
    'total' => 0.0,
    'path' => '/api/v2/products.json',
    'tag' => 'hot',
    'empty_str' => '',
    'zero_str' => '0',
    'null_val' => null,
];
$last_path = '';
$truthy_hits = 0;
$isset_hits = 0;
$cmp_acc = 0;

for ($i = 0; $i < 100; $i++) {
    if ($state['active'] && isset($state['path']) && !isset($state['missing']) && !isset($state['null_val'])) {
        $isset_hits++;
    }
    $p = $state['path'];
    if (str_starts_with($p, '/api/') && str_contains($p, 'products') && str_ends_with($p, '.json')) {
        $state['hits'] += 1;
        $state['total'] += 1.5;
        $last_path = $p;
    }
    if ($state['tag'] === 'hot' && $state['tag'] !== 'cold') {
        $cmp_acc += strcmp($state['tag'], 'alpha');
    }
    // PHP string truthiness edge cases: "" and "0" are falsy; "hot" is truthy
    if ($state['tag'] && !$state['empty_str'] && !$state['zero_str']) {
        $truthy_hits++;
    }
}

echo "osr_hits=" . $state['hits'] . "\n";
echo "osr_total=" . $state['total'] . "\n";
echo "osr_isset=" . $isset_hits . "\n";
echo "osr_truthy=" . $truthy_hits . "\n";
echo "osr_cmp=" . $cmp_acc . "\n";
echo "osr_last_path=" . $last_path . "\n";
echo "osr_count=" . count($state) . "\n";
echo "osr_is_array=" . (is_array($state) ? '1' : '0') . "\n";

// COW isolation check: shared copy of assoc array must NOT be mutated by JIT in-place writes
$orig = ['hits' => 10, 'flag' => true];
$copy = $orig;
for ($i = 0; $i < 80; $i++) {
    if ($copy['flag']) {
        $copy['hits'] += 1;
    }
}
echo "cow_orig=" . $orig['hits'] . ",cow_copy=" . $copy['hits'] . "\n";

// Exact strcmp edge cases (byte diff + prefix length diff)
$pairs = [
    ['a', 'z'],
    ['z', 'a'],
    ['abc', 'abc'],
    ['a', 'ab'],
    ['ab', 'a'],
    ['', ''],
    ['', 'x'],
];
$out = [];
for ($i = 0; $i < 50; $i++) {
    $acc = 0;
    $acc += strcmp('a', 'z');
    $acc += strcmp('z', 'a');
    $acc += strcmp('a', 'ab');
    $acc += strcmp('ab', 'a');
    if ($i === 49) {
        $out[] = $acc;
    }
}
foreach ($pairs as [$a, $b]) {
    $res = 0;
    for ($k = 0; $k < 40; $k++) {
        $res = strcmp($a, $b);
    }
    $out[] = $res;
}
echo "strcmp=" . implode(',', $out) . "\n";
