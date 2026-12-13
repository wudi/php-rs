<?php
// iters: 200000
class OffsetText {
    public string $text = 'a0z';
}
function leafOffset($s, $k) { return $s[$k]; }
function timeOffsets($mode, $n) {
    $source = new OffsetText;
    $text = $source->text;
    $shared = $text;
    $alias =& $shared;
    $key = -1;
    $i =& $key;
    $array = [3, 7, -1 => 5];
    $copy = $array;
    $ref =& $copy;
    $sum = 0;
    $start = hrtime(true);
    switch ($mode) {
        case 'plain':
            for ($j = 0; $j < $n; ++$j) {
                $sum += ($text[-1] === 'z');
            }
            break;
        case 'index':
            for ($j = 0; $j < $n; ++$j) {
                $sum += ($text[$i] === 'z');
            }
            break;
        case 'both':
            for ($j = 0; $j < $n; ++$j) {
                $sum += ($alias[$i] === 'z');
            }
            break;
        case 'property':
            for ($j = 0; $j < $n; ++$j) {
                $sum += ($source->text[$i] === 'z');
            }
            break;
        case 'array':
            for ($j = 0; $j < $n; ++$j) {
                $sum += ($ref[-1] === 5);
            }
            break;
        case 'key':
            for ($j = 0; $j < $n; ++$j) {
                $sum += ($array[$i] === 5);
            }
            break;
        case 'isset':
            for ($j = 0; $j < $n; ++$j) {
                if (isset($text[$i])) ++$sum;
            }
            break;
        case 'empty':
            $i = 1;
            for ($j = 0; $j < $n; ++$j) {
                if (empty($text[$i])) ++$sum;
            }
            break;
        case 'coalesce':
            $i = 3;
            for ($j = 0; $j < $n; ++$j) {
                $sum += ($text[$i] ?? 1);
            }
            break;
        case 'leaf':
            for ($j = 0; $j < $n; ++$j) {
                $sum += (leafOffset($text, -1) === 'z');
            }
            break;
        default:
            throw new InvalidArgumentException($mode);
    }
    $elapsed = hrtime(true) - $start;
    if ($sum !== $n) throw new LogicException("Unexpected sum $sum");
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'index';
for ($warm = 0; $warm < 40; ++$warm) timeOffsets($mode, 20);
echo timeOffsets($mode, 200000), "\n";
