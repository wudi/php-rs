<?php
declare(strict_types=1);

class Record {
    function __construct(public array $data) {}
    function read(string $key, mixed $fallback = null): mixed {
        return array_key_exists($key, $this->data) ? $this->data[$key] : $fallback;
    }
    function name(): string { return $this->data['name']; }
}

function scan($rows, $change = false) {
    static $calls = 0;
    ++$calls;
    $seen = [];
    foreach ($rows as $k => $row) {
        $name = $row->name();
        $seen[] = [$k, $name, $row->read('id'), $row->read('id', null),
                   $row->read('id', 'missing'), $row->read('tag', 17)];
        if ($change && $k === 'a') {
            unset($rows['b']);
            $rows['new'] = new Record(['name' => 'added', 'id' => 0]);
        }
    }
    return $seen;
}

$id = 'before';
$last = new Record(['name' => 'third', 'id' => &$id]);
$rows = ['a' => new Record(['name' => 'first', 'id' => null]),
         'b' => new Record(['name' => 'second', 'tag' => 42]), 7 => &$last];
$it = new ArrayIterator($rows);
for ($i = 0; $i < 180; ++$i) {
    $a = scan($rows);
    $b = scan($it);
}
$id = 'after';
var_dump($a === $b, $a, scan($rows, true), scan($it, true));
