<?php
function putValue($x, &$dest) { $dest = $x; }
function copyValue(&$x, $old) { return $x = $old + 1; }
class OutputBuffer {
    static function setValue($x, &$dest) { $dest = $x; }
    function apply($x, &$dest) { $dest = $x; }
}
function benchSends($mode, $obj, $n) {
    $sum = 0;
    $value = 0;
    switch ($mode) {
        case 'local':
            for ($i = 0; $i < $n; ++$i) {
                unset($out);
                putValue($i, $out);
                $sum += $out;
            }
            break;
        case 'static':
            for ($i = 0; $i < $n; ++$i) {
                unset($out);
                OutputBuffer::setValue($i, $out);
                $sum += $out;
            }
            break;
        case 'method':
            for ($i = 0; $i < $n; ++$i) {
                unset($out);
                $obj->apply($i, $out);
                $sum += $out;
            }
            break;
        case 'nested':
            for ($i = 0; $i < $n; ++$i) {
                unset($out);
                OutputBuffer::setValue($i + 1, $out);
                $sum += $out;
            }
            break;
        case 'same':
            for ($i = 0; $i < $n; ++$i) {
                unset($v);
                $v = $i;
                $sum += copyValue($v, $v);
            }
            break;
        case 'alias':
            $alias =& $value;
            for ($i = 0; $i < $n; ++$i) $sum += copyValue($value, $alias);
            break;
        case 'control':
            for ($i = 0; $i < $n; ++$i) {
                $obj->apply($i, $value);
                $sum += $value;
            }
            break;
        default: throw new LogicException();
    }
    return $sum;
}
$mode = $argv[1];
$obj = new OutputBuffer;
$n = 100000;
for ($i = 0; $i < 80; ++$i) benchSends($mode, $obj, 5);
$start = hrtime(true);
$sum = benchSends($mode, $obj, $n);
echo $sum, ' ', (hrtime(true) - $start) / $n, "\n";
