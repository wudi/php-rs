<?php
// Keep hits and misses equally frequent, including non-identical numeric strings.
function scan($mode, $values, $labels, $n) {
    $hits = 0;
    $needle = $labels[0];
    switch ($mode) {
        case 'label':
        case 'numeric':
            for ($i = 0; $i < $n; ++$i) {
                switch ($values[$i & 1]) {
                    case $needle: ++$hits; break;
                    default: break;
                }
            }
            break;
        case 'query':
            for ($i = 0; $i < $n; ++$i) {
                if ($values[$i & 1] != '') ++$hits;
            }
            break;
        case 'order':
            for ($i = 0; $i < $n; ++$i) {
                if ($values[$i & 1] < $needle) ++$hits;
            }
            break;
        case 'both':
        case 'integer':
            for ($i = 0; $i < $n; ++$i) {
                if ($values[$i & 1] == $labels[$i & 1]) ++$hits;
            }
            break;
    }
    return $hits;
}

$mode = $argv[1];
[$values, $labels] = match ($mode) {
    'label' => [['a', 'b'], ['b']],
    'numeric' => [['100', '101'], ['1e2']],
    'query' => [['', 'page=1&category=tea'], ['']],
    'order' => [['009', '11'], ['10']],
    'both' => [['abc', 'def'], ['abc', 'xyz']],
    'integer' => [[17, 11], [17, 12]],
};
for ($i = 0; $i < 100; ++$i) scan($mode, $values, $labels, 4);
$n = 200000;
$start = hrtime(true);
$hits = scan($mode, $values, $labels, $n);
$elapsed = hrtime(true) - $start;
if ($hits !== intdiv($n, 2)) throw new LogicException('Unexpected comparison result');
echo $hits, ' ', $elapsed / $n, "\n";
