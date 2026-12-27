<?php
declare(strict_types=1);
namespace LeafReturns;

class Checks {
    private const DIGITS = '[0-9]+';

    public static function digits(string $s): bool {
        return preg_match('/^' . self::DIGITS . '$/D', $s) === 1;
    }

    public static function translate(string $s): string {
        return strtr($s, "xy\0", 'AB!');
    }

    public static function suffix(string $s): string|false {
        return strpbrk($s, 'yz');
    }

    public static function checked(string $s): string {
        return strpbrk($s, 'yz');
    }
}

function contains(string $s): bool {
    return false !== strpos($s, 'x');
}

function probe($s) {
    return [Checks::digits($s), Checks::translate($s), Checks::suffix($s), contains($s)];
}

function checkReturn($s) {
    return Checks::checked($s);
}

function mutate(string &$s): bool {
    $s .= 'x';
    return contains($s);
}

function byReference($s) {
    $before = $s;
    $ok = mutate($s);
    return [$before, $s, $ok];
}

for ($i = 0; $i < 300; ++$i) {
    $warm = probe($i % 2 ? '00' : 'xyz');
    checkReturn('xyz');
    byReference('a');
}
var_dump($warm, probe("x\0z"), probe(''), probe("12\n"), byReference('abc'));
foreach ([42, [], new \stdClass] as $bad) {
    try {
        probe($bad);
    } catch (\TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}
try {
    checkReturn('abc');
} catch (\TypeError $e) {
    echo $e->getMessage(), "\n";
}

// An unchanged translation shares the original string until the next write.
$value = str_repeat('a', 15);
$alias =& $value;
$result = probe($alias);
debug_zval_dump($value);
$alias[0] = 'x';
var_dump($result, probe($alias));
