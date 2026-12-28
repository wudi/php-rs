<?php
declare(strict_types=1);

final class TextChecks {
    private const BODY = '[a-z]+';

    public static function matches(string $s): bool {
        return preg_match('/^' . self::BODY . '$/Du', $s) === 1;
    }
    public static function misses(string $s): bool {
        return 0 === preg_match('/^[a-z]+$/Du', $s);
    }
    public static function notZero(string $s): bool {
        return preg_match('/^[a-z]+$/Du', $s) !== 0;
    }
    public static function notOne(string $s): bool {
        return 1 !== preg_match('/^[a-z]+$/Du', $s);
    }
    public static function failed(string $s): bool {
        return preg_match('/^[a-z]+$/Du', $s) === false;
    }
}

function predicates($s) {
    return [TextChecks::matches($s), TextChecks::misses($s),
        TextChecks::notZero($s), TextChecks::notOne($s), TextChecks::failed($s),
        preg_last_error()];
}
function matchPair($pattern, $s) {
    return [preg_match($pattern, $s), preg_last_error()];
}
function splitPair($sep, $s) {
    return explode($sep, $s);
}
function joinPair($sep, $items) {
    return [implode($sep, $items), join($sep, $items)];
}

for ($i = 0; $i < 200; ++$i) {
    $s = $i % 2 ? 'abc' : '23';
    $warm = predicates($s);
    matchPair('/^a/u', $s);
    joinPair('-', splitPair('::', 'a::::b::'));
}

var_dump($warm, predicates(''), predicates("a\n"), predicates("\xff"), predicates('abc'));
var_dump(matchPair('/^a/u', "\xff"), matchPair('/^a/u', 'abc'), matchPair('/^a/u', 'b'));
var_dump(splitPair("\0", "\0a\0\0b"), joinPair('::', []), joinPair('-', [2, true, false, null, 'end']));
$value = 'left';
$parts = [&$value];
$joined = joinPair(' ', $parts);
$value = 'right';
var_dump($joined, joinPair(' ', $parts));
foreach ([fn() => predicates(5), fn() => splitPair('', 'a'), fn() => joinPair(',', 'x')] as $call) {
    try {
        $call();
    } catch (Throwable $e) {
        echo $e::class, "\n";
    }
}
