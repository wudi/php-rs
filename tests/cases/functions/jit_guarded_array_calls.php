<?php
declare(strict_types=1);

namespace Guarded {
    class Fields {
        public static function accepts($row): bool {
            return is_array($row) || fallback($row);
        }
        public static function contains($row, $key): bool {
            if ($row instanceof \ArrayAccess) return $row->offsetExists($key);
            if (is_float($key) || is_null($key)) $key = (string) $key;
            return array_key_exists($key, $row);
        }
    }

    function fallback($row) {
        echo "fallback ", get_debug_type($row), "\n";
        if ($row === false) throw new \Exception("rejected");
        return $row instanceof \ArrayAccess;
    }
    function test($row, $key) {
        return Fields::accepts($row) && Fields::contains($row, $key);
    }
    function typed(array $row, string|int $key): bool {
        return \array_key_exists($key, $row);
    }
    function typedCaller($row, $key) { return typed($row, $key); }
    function reversed($row, $key) { return array_key_exists($row, $key); }
    function reversedCaller($row, $key) { return reversed($row, $key); }
    function observable($row, $key) {
        if ($row instanceof \ArrayAccess) return false;
        if (is_null($key)) return false;
        $GLOBALS['observed']++;
        return array_key_exists($key, $row);
    }
    function observableCaller($row, $key) { return observable($row, $key); }
    function modified($row, $key) {
        if (is_float($key) || is_null($key)) $key = (string) $key;
        $key = 'missing';
        return array_key_exists($key, $row);
    }
    function modifiedCaller($row, $key) { return modified($row, $key); }
}

namespace Shadow {
    function is_array($row) { ++$GLOBALS['shadows']; return false; }
    function array_key_exists($key, $row) { ++$GLOBALS['shadows']; return false; }
    function accepts($row) { return is_array($row) || $row instanceof \ArrayAccess; }
    function contains($row, $key) { return array_key_exists($key, $row); }
    function probe($row, $key) { return accepts($row) || contains($row, $key); }
}

namespace {
    $observed = $shadows = $sum = 0;
    $n = 7;
    $row = ['id' => null, '' => true, '1.5' => 4, 3 => &$n, '03' => false];
    for ($i = 0; $i < 160; ++$i) {
        $key = ($i & 1) ? 'id' : 'missing';
        $sum += Guarded\test($row, $key);
        $sum += Guarded\typedCaller($row, $key);
        $sum += Guarded\reversedCaller($key, $row);
        $sum += Guarded\observableCaller($row, $key);
        $sum += Guarded\modifiedCaller($row, $key);
        $sum += Shadow\probe($row, $key);
    }
    var_dump($observed, $shadows, $sum);
    foreach (['id', 'missing', null, 1.5, '3', 3, '03', [], 'id'] as $key) {
        try { var_dump(Guarded\test($row, $key)); }
        catch (\TypeError $e) { echo $e->getMessage(), "\n"; }
    }
    foreach ([new ArrayObject($row), false, null, $row] as $value) {
        try { var_dump(Guarded\test($value, 'id')); }
        catch (Exception $e) { echo $e->getMessage(), "\n"; }
    }
    try { Guarded\typedCaller($row, 1.5); }
    catch (TypeError $e) { echo $e->getMessage(), "\n"; }
    var_dump(Guarded\typedCaller($row, 'id'));
}
