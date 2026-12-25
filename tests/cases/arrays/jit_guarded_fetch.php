<?php
namespace GuardedRead;

class Keys {
    static function accepts($a) { return is_array($a) || $a instanceof \ArrayAccess; }
    static function contains($a, $k) {
        if ($a instanceof \ArrayAccess) return $a->offsetExists($k);
        if (is_null($k) || is_float($k)) $k = (string) $k;
        return array_key_exists($k, $a);
    }
}

function wrapped($a, $k) {
    if (Keys::accepts($a) && Keys::contains($a, $k)) return $a[$k];
    return 'absent';
}
function lookup($a, $k) {
    return \array_key_exists($k, $a) ? $a[$k] : 'absent';
}
function present($a, $k) {
    return isset($a[$k]) ? $a[$k] : 'absent';
}
function lookupChain($a, $k) {
    return \is_array($a) && \array_key_exists($k, $a) ? $a[$k] : 'absent';
}
function literals($a) {
    return [
        isset($a['id']) ? $a['id'] : 'absent',
        \array_key_exists('id', $a) ? $a['id'] : 'absent',
        \array_key_exists('id', $a) ? $a['other'] : 'absent',
    ];
}
function path($a, $parts) {
    foreach ($parts as $k) {
        if (Keys::accepts($a) && Keys::contains($a, $k)) $a = $a[$k];
        else return 'absent';
    }
    return $a;
}
function controls($a, $b, $k) {
    return [
        \array_key_exists($k, $a) ? $b[$k] : 'absent',
        !empty($a[$k]) ? $a[$k] : 'empty',
        \array_key_exists($k, $a) ? $a[$k = 'other'] : 'absent',
    ];
}

$n = 7;
$a = ['id' => &$n, 'other' => 12, 0 => false, '03' => '', 3 => null, 'x' => [1, 2]];
$sum = 0;
for ($i = 0; $i < 120; ++$i) {
    $sum += wrapped($a, 'id') + lookup($a, 'id') + present($a, 'id') + lookupChain($a, 'id');
    $sum += path(['row' => $a], ['row', 'id']) + literals($a)[2] + controls($a, ['id' => 5], 'id')[0];
}
var_dump($sum);
foreach (['id', 'missing', 3, '3', '03', '0', 'x', false] as $k) {
    var_dump(wrapped($a, $k), lookup($a, $k), present($a, $k), lookupChain($a, $k));
}
$copy = lookup($a, 'id');
$n = null;
var_dump($copy, literals($a), controls($a, ['id' => 5], 'id'), path(['row' => $a], ['row', 'id']));
unset($a['id']);
var_dump(literals($a), path(['row' => $a], ['row', 'id']), wrapped(null, 'id'));
try { lookup($a, []); } catch (\TypeError $e) { echo $e->getMessage(), "\n"; }

class Observed implements \ArrayAccess {
    function offsetExists($k): bool { echo "exists $k\n"; return $k === 'id'; }
    function offsetGet($k): mixed { echo "get $k\n"; return 9; }
    function offsetSet($k, $v): void {}
    function offsetUnset($k): void {}
}
$obj = new Observed();
foreach (['id', 'missing'] as $k) var_dump(wrapped($obj, $k), present($obj, $k));
var_dump(wrapped(['id' => 'back'], 'id'), present(['id' => 0], 'id'));
