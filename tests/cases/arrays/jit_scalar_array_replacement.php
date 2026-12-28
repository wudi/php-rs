<?php
declare(strict_types=1);

function replaceRows($rows, $key, $new) {
    static $runs = 0;
    ++$runs;
    $copy = $rows;
    $rows[$key] = $new;
    $rows['old'] = [1, 'two', null];
    $rows['old'] = $new;
    $rows[] = $rows[$key];
    return [$copy[$key] ?? 'absent', $rows, isset($rows[$key]), array_key_exists($key, $rows)];
}

function visit(iterable $rows, $link = false) {
    static $runs = 0;
    ++$runs;
    $seen = [];
    $value = ['initial' => str_repeat('v', 12)];
    if ($link) $alias =& $value;
    foreach ($rows as $key => $value) {
        $seen[$key] = $value;
        $value = ['retired' => $key, 2 => 'end'];
        if (is_array($rows)) unset($rows[$key]);
    }
    foreach ($seen as $value) {
        $value = [str_repeat('x', 20), $value];
    }
    return [$seen, $value, $alias ?? null];
}

$rows = ['01' => [1, 2], 1 => ['v' => null], 8 => 'gap', 'last' => null];
unset($rows[8]);
for ($i = 0; $i < 180; ++$i) {
    $result = replaceRows($rows, $i % 2 ? '01' : '1', "r$i");
    $walk = visit($rows);
}
var_dump($result, $walk, visit(new ArrayIterator($rows)), visit([], true));
$external = 'before';
$rows[1] =& $external;
var_dump(replaceRows($rows, '1', null), $external, visit($rows, true));

class OnRelease {
    public function __destruct() { echo "released\n"; }
}
function overwrite($notify) {
    $data = ['slot' => $notify ? [new OnRelease()] : ['a', 'b']];
    $data['slot'] = 'now';
    echo $notify ? $data['slot'] : '';
}
for ($i = 0; $i < 180; ++$i) overwrite(false);
overwrite(true);
echo "\n";

function offsets($data, $key, $linked = false) {
    if ($linked) $alias =& $key;
    return [
        $data[$key] ?? 'missing',
        isset($data[$key]) ? $data[$key] : 'unset',
        array_key_exists($key, $data) ? $data[$key] : 'absent',
        $data[$key],
    ];
}
for ($i = 0; $i < 180; ++$i) offsets($rows, '01');
set_error_handler(static function ($level, $message) {
    echo $message, "\n";
});
var_dump(offsets($rows, '1', true), offsets($rows, 'last'), offsets($rows, 'gone'));
try {
    offsets($rows, []);
} catch (TypeError $error) {
    echo $error::class, "\n";
}
restore_error_handler();
