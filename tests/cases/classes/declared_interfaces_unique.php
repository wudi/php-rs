<?php
// get_declared_interfaces() walks EG(class_table), so every interface appears
// once. php-rs also carries the reference build's MINIT registry, and a
// builtin interface that enters class_order when a class first needs it used
// to be reported a second time.
$early = count(get_declared_interfaces());
class C implements Countable, ArrayAccess {
    public function count(): int { return 0; }
    public function offsetExists($o): bool { return false; }
    public function offsetGet($o): mixed { return null; }
    public function offsetSet($o, $v): void {}
    public function offsetUnset($o): void {}
}
$late = get_declared_interfaces();
var_dump(count($late) - $early);
$dups = array_filter(array_count_values($late), fn($n) => $n > 1);
var_dump($dups);
var_dump(in_array('Countable', $late, true));
