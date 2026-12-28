<?php
ini_set('memory_limit', '64M');
function appendCopies(string $source): array {
    $rows = [];
    foreach ([1, 7, 32, 16359, 16360, 16361, 32768] as $length) {
        $part = substr($source, 0, $length);
        $keys = [$part => $length];
        $buffer = $part;
        $buffer .= $part;
        $buffer .= "\0\xff";
        $rows[] = [$keys, $part, $buffer];
    }
    return $rows;
}

$source = str_repeat("abc\0", 8192);
$base = memory_get_usage();
$rows = appendCopies($source);
$live = memory_get_usage();
foreach ($rows as [$keys, $part, $buffer]) {
    echo $keys[$part], ' ', strlen($buffer), ' ',
         (int) ($buffer === $part . $part . "\0\xff"), "\n";
}
var_dump($live > $base, memory_get_peak_usage() >= $live);
var_dump(@ini_set('memory_limit', '1M'), ini_get('memory_limit'));
unset($rows, $part, $keys, $buffer);
var_dump(memory_get_usage() < $live);
