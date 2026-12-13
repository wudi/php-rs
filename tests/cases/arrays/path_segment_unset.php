<?php
foreach (['', '.', 'field', 'a.b.', '.a..b', "x\0.\0y"] as $path) {
    foreach ([-2, -1, 0, 1, 2, 9, PHP_INT_MAX] as $limit) {
        $parts = explode('.', $path, $limit);
        $source = $parts;
        foreach ($parts as $key => $part) {
            unset($parts[$key]);
            echo $key, '=', bin2hex($part), ' ';
        }
        $parts[] = 'next';
        echo json_encode([$source, $parts]), "\n";
    }
}
$x = 7;
$source = ['first' => 1, 'hole' => 2, 'alias' => &$x, 'tail' => 3];
unset($source['hole']);
next($source);
$copy = $source;
unset($copy['missing'], $copy['alias']);
$x = 19;
var_dump(key($source), current($source), key($copy), current($copy), $copy);
class DetachedValue {
    public function __destruct() {
        global $items;
        echo "removed ", implode(',', array_keys($items)), "\n";
        $items['inserted'] = 4;
    }
}
$items = ['before' => 1, 'object' => new DetachedValue, 'after' => 2];
unset($items['object']);
var_dump($items);
