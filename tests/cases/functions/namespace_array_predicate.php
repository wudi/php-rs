<?php
declare(strict_types=1);
namespace Predicate;

function tail($v) {
    echo "tail ", get_debug_type($v), "\n";
    return $v instanceof \ArrayAccess;
}
class Gate {
    public static function accepts($v): bool { return is_array($v) || tail($v); }
}
class Child extends Gate {
    public static function accepts($v): bool { echo "override\n"; return false; }
}
function probe($v) { return is_array($v); }
function cleanup($v) {
    try { return is_array($v) || tail($v); }
    finally { echo "done\n"; }
}
function wrong($v): int { return is_array($v); }
function observe(&$v) { $v = null; return is_array($v); }
foreach ([[], [1], new \ArrayObject, 42, []] as $v) {
    var_dump(Gate::accepts($v), Child::accepts($v), probe($v), cleanup($v));
}
for ($i = 0; $i < 3; $i++) {
    $v = [1];
    try { wrong($v); } catch (\TypeError $e) { echo $e->getMessage(), "\n"; }
    var_dump(observe($v), $v);
}

// A resolved fallback remains bound at that site. A new site sees the local function.
if (true) {
    function is_array($v) { echo "local\n"; return false; }
}
function late($v) { return is_array($v); }
for ($i = 0; $i < 3; $i++) {
    $v = [];
    var_dump(probe($v), Gate::accepts($v), late($v));
}

namespace Shadow;
function is_array(&$v) { $v = 12; echo "shadow\n"; return false; }
class Gate {
    public static function accepts($v) { return is_array($v) || $v === 12; }
}
for ($i = 0; $i < 3; $i++) {
    $v = [];
    var_dump(Gate::accepts($v), $v);
}
