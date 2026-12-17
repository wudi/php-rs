<?php
function choose($x) {
    try {
        return match ($x) {
            -4 => 'a', -3 => 'b', -2 => 'first', -2 => 'second',
            '-2' => 'string', 0 => 'zero', 1 => 'one', 2 => 'two', 4 => 'four',
        };
    } catch (UnhandledMatchError $e) {
        return $e->getMessage();
    } finally {
        echo "checked ";
    }
}
function loose($x) {
    switch ($x) {
        case -4: return 'min';
        case -3: return 'low';
        case -2: echo 'first ';
        case -2: return 'fallthrough';
        case 0: return 'zero';
        case 2: return 'two';
        case 4: return 'four';
        default: return 'miss';
    }
}
foreach ([-4, -3, -2, '-2', '-2e0', -1, 0, 1, 2, 3, 4, true, null, 2.0, PHP_INT_MIN, PHP_INT_MAX] as $x) {
    echo choose($x), ' ', loose($x), "\n";
}
$code = 'return match ($subject) {
    -4 => 40, -3 => 30, -2 => 20, -1 => 10,
    0 => 0, 1 => 1, 2 => 2, 3 => 3, default => 99
};';
$path = tempnam(sys_get_temp_dir(), 'dispatch');
try {
    file_put_contents($path, '<?php ' . $code);
    foreach ([-4, 0, 3, 99, '3'] as $subject) {
        $load = include $path;
        echo $load, ' ', eval($code), "\n";
    }
} finally {
    unlink($path);
}

function two_sites($k) {
    $a = match ($k) {
        0 => 10, 1 => 11, 2 => 12, 3 => 13, 4 => 14,
        5 => 15, 6 => 16, 7 => 17, default => -1
    };
    $b = match ($k) {
        'a' => 20, 'key' => 21, 'b' => 22, 'key' => 23, 'c' => 24,
        'd' => 25, 'e' => 26, 'f' => 27, default => -2
    };
    return [$a, $b];
}
foreach ([1, 'key', 'f', 7, '1', 'unknown'] as $k) {
    echo json_encode(two_sites($k)), "\n";
}
