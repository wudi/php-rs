<?php
namespace NestedSends;

class Headers {
    const NEEDLE = 'absent';
    public array $store = ['one', 'two'];

    public function get($arg) {
        return $arg ? $this->store : [];
    }
}

function work($src, $n, $kind) {
    $total = 0;
    $value = 'payload';
    $items = ['one', 'two'];
    switch ($kind) {
        case 'call':
            for ($i = 0; $i < $n; ++$i) $total += strlen(implode(', ', $src->get($i)));
            break;
        case 'array':
            for ($i = 0; $i < $n; ++$i) $total += strlen(implode(', ', [$value, $value]));
            break;
        case 'constant':
            for ($i = 0; $i < $n; ++$i) $total += strpos($value, Headers::NEEDLE) === false;
            break;
        case 'nested':
            for ($i = 0; $i < $n; ++$i) $total += strlen(strtoupper(strrev(implode(', ', $items))));
            break;
        case 'control':
            for ($i = 0; $i < $n; ++$i) $total += strlen(implode(', ', $items));
            break;
        default:
            throw new \InvalidArgumentException($kind);
    }
    return $total;
}

$src = new Headers;
$n = 150000;
// Heat the caller itself before timing the argument expressions inside its loop.
for ($j = 0; $j < 160; ++$j) work($src, 2, $argv[1]);
$warm = work($src, $n, $argv[1]);
$start = hrtime(true);
$total = work($src, $n, $argv[1]);
$ns = (hrtime(true) - $start) / $n;
echo $warm, ' ', $total, ' ', $ns, "\n";
