<?php
class CachedPath {
    public ?string $path = null;
    function get($part) {
        return $this->path ??= '/prefix/' . $part;
    }
    function set($value) {
        return $this->path = $value;
    }
}
function offsetPair($pos, $trailing) {
    return [$pos - $trailing, 1 + $trailing, $pos * $trailing];
}
for ($i = 0; $i < 500; ++$i) {
    $p = new CachedPath;
    $s = $p->get((string) $i);
    $s[0] = '#';
    $p->path = null;
    $t = $p->set('item' . $i);
    $p->path[0] = 'I';
    offsetPair($i, (bool) ($i % 2));
}
var_dump($s, $t, $p->path);
$p->path = null;
$copy = $p->get('test');
$copy .= '!';
var_dump($copy, $p->get('skip'));
$alias =& $p->path;
var_dump($p->set('changed'), $alias);
foreach ([true, false, 1, 1.5, '3'] as $trailing) {
    var_dump(offsetPair(12, $trailing));
}
var_dump(offsetPair(PHP_INT_MIN, true), offsetPair(true, PHP_INT_MAX));
