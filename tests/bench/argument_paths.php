<?php
// iters: 200000
function readArgument($v) { return $v + 1; }
function incrementArgument(&$v) { return ++$v; }
function incrementTyped(int &$v = 0) { return ++$v; }
function readByte($byte) { return ord($byte); }
class ArgumentRows {
    public array $items = [1, 3];
    function read($n) {
        $sum = 0;
        for ($i = 0; $i < $n; ++$i) {
            $sum += readArgument($this->items[$i & 1]);
        }
        return $sum;
    }
}
function timeArgumentPaths($mode, $n) {
    $holder = new ArgumentRows;
    $row = [1, 3];
    $ref =& $row;
    $value = 2;
    $alias =& $value;
    $text = 'az';
    $index = -1;
    $offset =& $index;
    $sum = 0;
    $expected = 3 * $n;
    $start = hrtime(true);
    switch ($mode) {
        case 'property':
            for ($i = 0; $i < $n; ++$i) {
                $sum += readArgument($holder->items[$i & 1]);
            }
            break;
        case 'this':
            $sum = $holder->read($n);
            break;
        case 'array':
            for ($i = 0; $i < $n; ++$i) {
                $sum += readArgument($ref[$i & 1]);
            }
            break;
        case 'constant':
            for ($i = 0; $i < $n; ++$i) {
                $sum += readArgument($ref[1]);
            }
            $expected = 4 * $n;
            break;
        case 'value':
            for ($i = 0; $i < $n; ++$i) {
                $sum += readArgument($alias);
            }
            break;
        case 'typed':
            for ($i = 0; $i < $n; ++$i) {
                incrementTyped($alias);
            }
            $sum = $value;
            $expected = $n + 2;
            break;
        case 'string':
            for ($i = 0; $i < $n; ++$i) {
                $sum += readByte($text[$offset]);
            }
            $expected = 122 * $n;
            break;
        case 'reference':
            for ($i = 0; $i < $n; ++$i) {
                incrementArgument($alias);
            }
            $sum = $value;
            $expected = $n + 2;
            break;
        default:
            throw new InvalidArgumentException($mode);
    }
    $elapsed = hrtime(true) - $start;
    if ($sum !== $expected) {
        throw new LogicException("Unexpected sum $sum");
    }
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'property';
for ($warm = 0; $warm < 40; ++$warm) {
    timeArgumentPaths($mode, 20);
}
echo timeArgumentPaths($mode, 200000), "\n";
