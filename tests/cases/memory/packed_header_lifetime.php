<?php
// A warm worker must give each request fresh defaults and static storage.
function packed_rows(string $suffix, array $defaults = [[], ['x'], ['key' => ['y']]]): array {
    static $calls = 0;
    $copy = $defaults;
    $copy[0][] = ++$calls;
    $copy[1][0] .= $suffix;
    $copy[2]['key'][] = $copy[1][0] . $suffix;
    return [$calls, $defaults, $copy];
}

ini_set('memory_limit', '64M');
foreach (["\0", "\xff"] as $byte) {
    $suffix = $byte . str_repeat('e', 3);
    [$calls, $original, $copy] = packed_rows($suffix);
    echo $calls, ' ', json_encode($original), ' ', bin2hex($copy[2]['key'][1]), "\n";
    $alias = $copy[1];
    unset($copy[1][0]);
    $copy[1][] = $alias[0];
    $copy[1]['key'] = $alias;
    $copy[1][1] .= $copy[1][1];
    echo implode(',', array_keys($copy[1])), ' ', bin2hex($copy[1][1]), ' ',
         bin2hex($copy[1]['key'][0]), "\n";
}

// Keep a raw output buffer live while separating packed and mixed tables.
$before = memory_get_usage();
ob_start();
$rows = [];
foreach ([1, 8, 1024, 1025, 4096] as $count) {
    $row = array_fill(0, $count, $suffix);
    $rows[] = $row;
    $row[] = $suffix;
    $row['tail'] = $suffix . $count;
    echo count($rows[array_key_last($rows)]), '/', count($row), ' ';
}
$live = memory_get_usage();
$failed = @ini_set('memory_limit', '1M');
$report = ob_get_clean();
unset($row, $rows);
echo $report, "\n";
var_dump($live > $before, memory_get_usage() < $live, $failed, ini_get('memory_limit'));

class PackedDrop {
    function __construct(private string $name) {}
    function __destruct() {
        echo $this->name, "\n";
        if ($this->name === 'first') throw new RuntimeException('released');
    }
}

try {
    $children = [[new PackedDrop('first')], 'other' => [new PackedDrop('last')]];
    $alias = $children;
    unset($children, $alias);
} catch (RuntimeException $error) {
    echo $error->getMessage(), "\n";
}
