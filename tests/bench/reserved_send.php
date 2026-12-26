<?php
function scoreParts($key, $a, $b, $c) { return $key + $a + $b + $c; }
function scoreRef($key, &$a, $b, $c) { return $key + $a + $b + $c; }

function runParts($mode, $score, $data, $n) {
    $sum = 0;
    $a = 5;
    $b = 6;
    $c = 7;
    switch ($mode) {
        case 'computed':
            for ($i = 0; $i < $n; ++$i) $sum += $score($i, $i % 10, $i % 11, $i % 12);
            break;
        case 'lookup':
            for ($i = 0; $i < $n; ++$i) {
                $sum += $score($i, $data['price'] ?? 3, $data['fee'] ?? 2, strlen($data['name']));
            }
            break;
        case 'adjacent':
        case 'reference':
            for ($i = 0; $i < $n; ++$i) $sum += $score($i, $a, $b, $c);
            break;
        default: throw new LogicException();
    }
    return $sum;
}

$mode = $argv[1];
$score = $mode === 'reference' ? 'scoreRef' : 'scoreParts';
$data = ['price' => 9, 'name' => 'php-rs'];
for ($i = 0; $i < 80; ++$i) runParts($mode, $score, $data, 3);
$n = 100000;
$t = hrtime(true);
$sum = runParts($mode, $score, $data, $n);
echo $sum, ' ', (hrtime(true) - $t) / $n, "\n";
