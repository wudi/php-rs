<?php
namespace Bench;

function decodeKey($s) { return \rawurldecode($s); }

function run($mode, $s, $n) {
    $sum = 0;
    switch ($mode) {
        case 'raw':
            for ($i = 0; $i < $n; ++$i) $sum += strlen(\rawurldecode($s));
            break;
        case 'form':
            for ($i = 0; $i < $n; ++$i) $sum += strlen(\urldecode($s));
            break;
        case 'wrapper':
            for ($i = 0; $i < $n; ++$i) $sum += strlen(decodeKey($s));
            break;
        case 'first':
            $pair = $s . '=value';
            for ($i = 0; $i < $n; ++$i) $sum += \strlen(explode('=', $pair)[0]);
            break;
        case 'formquery':
            $pair = $s . '=value';
            for ($i = 0; $i < $n; ++$i) $sum += strlen(urldecode(explode('=', $pair)[0]));
            break;
        case 'other':
            $pair = 'key=' . $s;
            for ($i = 0; $i < $n; ++$i) $sum += strlen(rawurldecode(explode('=', $pair)[1]));
            break;
        case 'query':
            $pair = $s . '=value';
            for ($i = 0; $i < $n; ++$i) $sum += strlen(rawurldecode(explode('=', $pair)[0]));
            break;
        default: throw new \InvalidArgumentException($mode);
    }
    return $sum;
}
$mode = $argv[1];
$s = match ($argv[2]) {
    'plain' => 'category',
    'escaped' => 'category%2Fnew%20items+%00',
    'plus' => 'a+b+c',
};
$n = 120000;
for ($i = 0; $i < 16; ++$i) run($mode, $s, 64);
$t = hrtime(true);
$sum = run($mode, $s, $n);
$elapsed = hrtime(true) - $t;
echo $sum, ' ', $elapsed / $n, "\n";
