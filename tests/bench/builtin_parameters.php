<?php
// Keep the argument parser hot, including calls that need ordinary coercion.
function runParameters($kind, $n) {
    $sum = 0;
    $text = "a,b,c,d";
    $items = [7, 3, 1];
    switch ($kind) {
        case 'defaults':
            for ($i = 0; $i < $n; ++$i) $sum += substr_count($text, ',');
            break;
        case 'supplied':
            for ($i = 0; $i < $n; ++$i) $sum += substr_count($text, ',', 0, 5);
            break;
        case 'alternating':
            for ($i = 0; $i < $n; ++$i) {
                $sum += ($i & 1) ? substr_count($text, ',') : substr_count($text, ',', 0, 5);
            }
            break;
        case 'regex':
            for ($i = 0; $i < $n; ++$i) $sum += strlen(preg_replace('/z/', '!', $text));
            break;
        case 'varying':
            for ($i = 0; $i < $n; ++$i) {
                $sum += strlen(($i & 1) ? preg_replace('/z/', '!', $text)
                    : preg_replace('/z/', '!', $text, 1));
            }
            break;
        case 'reference':
            for ($i = 0; $i < $n; ++$i) {
                $copy = $items;
                $sum += array_shift($copy);
            }
            break;
        case 'coerce':
            for ($i = 0; $i < $n; ++$i) $sum += substr_count($text, ',', '2');
            break;
        case 'override':
            for ($i = 0; $i < $n; ++$i) $sum += hash_equals($text, $text);
            break;
        default:
            throw new InvalidArgumentException($kind);
    }
    return $sum;
}

$n = 120000;
for ($i = 0; $i < 160; ++$i) runParameters($argv[1], 2);
$warm = runParameters($argv[1], $n);
$start = hrtime(true);
$total = runParameters($argv[1], $n);
$ns = (hrtime(true) - $start) / $n;
echo $warm, ' ', $total, ' ', $ns, "\n";
