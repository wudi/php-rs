<?php

function mark_match(mixed $x): string {
    return match ($x) {
        '01' => 's01', 1 => 'i1', '1e0' => 'sci', " 1 " => 'ws',
        NAN => 'nan', true => 'true', null => 'null', default => 'other',
    };
}

foreach (['01', 1, '1e0', ' 1 ', NAN, true, null, 7] as $v) {
    echo mark_match($v), "\n";
}

// Duplicate labels are resolved by the first matching arm; references retain identity.
$a = 1;
echo match ($a) { 1 => 'first', 1 => 'second', default => 'miss' }, "\n";
$ref =& $a;
echo match ($ref) { 1 => 'ref', default => 'miss' }, "\n";

try {
    echo match (99) { 1, 2 => 'hit' }, "\n";
} catch (UnhandledMatchError $e) {
    echo get_class($e), "\n";
}

// Integer and non-numeric string chains exercise both ends and a middle miss.
foreach ([0, 7, 15, 16, 24, 25, 'x0', 'x7', 'x15', 'x16', 'x24', 'x25', 'miss'] as $v) {
    switch ($v) {
        case 0: case 1: case 2: case 3: case 4: case 5: case 6: case 7:
            echo "I-low\n"; break;
        case 8: case 9: case 10: case 11: case 12: case 13: case 14: case 15:
            echo "I-high\n"; break;
        default: echo "I-miss\n";
    }
}
foreach (['x0', 'x1', 'x2', 'x3', 'x4', 'x5', 'x6', 'x7', 'x8', 'x9', 'x10', 'x11', 'x12', 'x13', 'x14', 'x15'] as $v) {
    switch ($v) {
        case 'x0': case 'x1': case 'x2': case 'x3': case 'x4': case 'x5': case 'x6': case 'x7':
            echo "S-low\n"; break;
        case 'x8': case 'x9': case 'x10': case 'x11': case 'x12': case 'x13': case 'x14': case 'x15':
            echo "S-high\n"; break;
        default: echo "S-miss\n";
    }
}

$n = 0;
try {
    switch (2) {
        case 1: $n++;
        case 2: $n++;
        case 3: $n++;
        default: $n++;
    }
} finally {
    $n += 10;
    echo "finally:$n\n";
}
echo "break:$n\n";

$tmp = tempnam(sys_get_temp_dir(), 'indexed-case-');
file_put_contents($tmp, '<?php return match ("01") { "01" => "included", default => "bad" };');
echo include $tmp, "\n";
unlink($tmp);
echo eval('return match ("1e0") { "1e0" => "evaluated", default => "bad" };'), "\n";
