<?php
class StaticCaller {
    private static function add($n) { return $n + 1; }

    public function observe($n) {
        gc_collect_cycles();
        $before = gc_status()['roots'];
        $value = self::add($n);
        $value = static::add($value);
        return [$value, gc_status()['roots'] - $before];
    }
}

$caller = new StaticCaller;
$roots = [];
for ($i = 0; $i < 100; ++$i) {
    [$value, $delta] = $caller->observe($i);
    $roots[$delta] = ($roots[$delta] ?? 0) + 1;
}
var_dump($value, $roots);
