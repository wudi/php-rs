<?php
function countMatches($bytes, $needle, $n) {
    $count = 0;
    for ($i = 0; $i < $n; ++$i) $count += substr_count($bytes, $needle);
    return $count;
}

[$bytes, $needle] = match ($argv[1]) {
    'single' => [str_repeat("a,b,c\0", 8192), ','],
    'dense' => [str_repeat('abc', 16384), 'abc'],
    'gapped' => [str_repeat('abc,', 12288), 'abc'],
    'sparse' => [str_repeat(str_repeat('ab', 200) . 'xyz', 122), 'xyz'],
    'missing' => [str_repeat('ab', 24576), 'ajax'],
    'prefix' => [str_repeat('x', 49152), str_repeat('x', 32) . 'z'],
};
for ($i = 0; $i < 160; ++$i) countMatches('abcd', 'a', 1);
$n = 420;
$warm = countMatches($bytes, $needle, $n);
$start = hrtime(true);
$total = countMatches($bytes, $needle, $n);
$ns = (hrtime(true) - $start) / $n;
echo $warm, ' ', $total, ' ', $ns, "\n";
