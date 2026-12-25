<?php
namespace Bench;

function inputs($mode, $text, $offset, $price, $n) {
    $sum = 0;
    switch ($mode) {
        case 'default':
        case 'null':
            for ($i = 0; $i < $n; ++$i) $sum += strlen(substr($text ?? 'fallback', $offset ?? 0));
            break;
        case 'cast':
        case 'coerce':
            for ($i = 0; $i < $n; ++$i) $sum += strlen(rawurldecode((string) $text));
            break;
        case 'format':
            for ($i = 0; $i < $n; ++$i) $sum += strlen(number_format((float) $price, 2, '.', ','));
            break;
        case 'integer':
            for ($i = 0; $i < $n; ++$i) $sum += strlen(number_format($price, 2));
            break;
        case 'plain':
            for ($i = 0; $i < $n; ++$i) $sum += strlen(rawurldecode($text));
            break;
        default: throw new \LogicException();
    }
    return $sum;
}

$mode = $argv[1];
$text = match ($mode) { 'null' => null, 'coerce' => 123, default => 'te%61' };
$offset = $mode === 'null' ? null : 1;
$price = $mode === 'integer' ? PHP_INT_MAX : 1234.5;
for ($i = 0; $i < 80; ++$i) inputs($mode, $text, $offset, $price, 3);
$n = 60000;
$t = hrtime(true);
$sum = inputs($mode, $text, $offset, $price, $n);
echo $sum, ' ', (hrtime(true) - $t) / $n, "\n";
