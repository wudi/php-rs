<?php
// A key, a shared operand and the append destination start with the same bytes.
foreach ([1, 2, 3, 7, 8, 15, 16, 31, 32, 63, 64, 65, 3048, 3049, 65536] as $n) {
    $s = str_repeat('p', $n);
    $original = $s;
    $map = [$s => $s];
    foreach (["", "\0", "\xff!", "€", $original] as $tail) {
        $joined = $s . $tail;
        $s .= $tail;
        if ($s !== $joined || $map[$original] !== $original) {
            echo "mismatch ", $n, "\n";
        }
    }
    $s .= $s;
    echo $n, " ", strlen($s), " ", crc32($s), " ", isset($map[$s]) ? 'old' : 'new', "\n";
    unset($map, $original, $joined, $s, $tail);
}

// Validate both shared and detached views after appending an invalid byte.
$text = str_repeat("é", 8);
$saved = $text;
var_dump(preg_match('//u', $text));
$text .= "\xff";
var_dump(preg_match('//u', $text), preg_match('//u', $saved));

$start = memory_get_usage();
$prefix = str_repeat('a', 65536);
$result = $prefix . "\0";
$alias = $result;
$result .= $result;
$live = memory_get_usage();
unset($result);
$held = memory_get_usage();
var_dump($live > $start, $held < $live, $alias === $prefix . "\0");
unset($alias, $prefix);
var_dump(memory_get_usage() < $held);
