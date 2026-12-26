<?php
function adjust(int $x, int &$offset = 2): int { return $offset + $x; }
class Adjuster {
    static function apply(int $x, int &$offset = 2): int { return $offset + $x; }
    static function regular(int $x, int $offset = 2): int { return $offset + $x; }
    function instance(int $x, int &$offset = 2): int { return $offset + $x; }
    static function matches(string $pattern, string $text, ?array &$out = null): int {
        return preg_match($pattern, $text, $out);
    }
}

function measure($mode, $obj, $n) {
    $sum = 0;
    $offset = 2;
    $alias =& $offset;
    switch ($mode) {
        case 'global':
            for ($i = 0; $i < $n; ++$i) $sum += adjust($i);
            break;
        case 'static':
            for ($i = 0; $i < $n; ++$i) $sum += Adjuster::apply($i);
            break;
        case 'pending':
            for ($i = 0; $i < $n; ++$i) $sum += Adjuster::regular($i % 100);
            break;
        case 'method':
            for ($i = 0; $i < $n; ++$i) $sum += $obj->instance($i);
            break;
        case 'regex':
            for ($i = 0; $i < $n; ++$i) $sum += Adjuster::matches('/^ab/', 'xyz');
            break;
        case 'reference':
            for ($i = 0; $i < $n; ++$i) $sum += Adjuster::apply($i, $alias);
            break;
        case 'plain':
            for ($i = 0; $i < $n; ++$i) $sum += Adjuster::regular($i);
            break;
        default: throw new LogicException();
    }
    return $sum;
}
$obj = new Adjuster;
$mode = $argv[1];
for ($i = 0; $i < 100; ++$i) measure($mode, $obj, 3);
$n = 60000;
$t = hrtime(true);
$sum = measure($mode, $obj, $n);
echo $sum, ' ', (hrtime(true) - $t) / $n, "\n";
