<?php
declare(strict_types=1);
namespace ShortDispatch;

function probe($needle, array $values): array {
    return [in_array($needle, $values, true), array_search($needle, $values, true)];
}

function inspectBytes(string $text, string $mask, string $part): array {
    return [
        bin2hex(trim($text, $mask)), bin2hex(ltrim($text, $mask)), bin2hex(rtrim($text, $mask)),
        str_starts_with($text, $part), str_ends_with($text, $part), str_contains($text, $part),
        preg_match('/é/u', $text),
    ];
}

function callbackFrame(): void {
    foreach (debug_backtrace() as $frame) {
        if (in_array($frame['function'], ['array_map', 'array_filter'], true)) {
            echo $frame['function'], ' ', count($frame['args']), "\n";
        }
    }
}

$live = "é\0";
$obj = new \stdClass;
$packed = ['0', 'deleted', 0, &$live, $obj, false, null, "é\0"];
unset($packed[1]);
$hash = ['00' => &$live, -8 => $obj, 7 => 0, 'gone' => false, 'last' => "é\0"];
unset($hash['gone']);
$snapshot = $hash;
$hash['new'] = true;
for ($i = 0; $i < 100; ++$i) {
    $hit = probe("é\0", $packed);
    $bytes = inspectBytes(" \té\0\t", " \t", "é\0");
}
var_dump($hit, $bytes);
foreach (['0', 0, false, null, $obj, clone $obj, "é\0", true, 0.0, []] as $needle) {
    var_dump(probe($needle, $packed), probe($needle, $hash));
}
$live = 'changed';
var_dump(probe("é\0", $snapshot), probe('changed', $hash), probe(true, $snapshot));
var_dump(in_array(0, ['00']), array_search(0, ['00']), probe('x', []));
foreach ([['', '', ''], ["\xff\0x\0", "\xff\0", "\0"], ['///', '/', '/'],
          ['abÉba', 'abc', 'É'], ['xyz', 'a..z', ''], ["a\0b", '', "b"]] as $row) {
    var_dump(inspectBytes(...$row));
}
var_dump(bin2hex(trim("\v\0 é\0\r")), bin2hex(strtoupper(strtolower("Äb\0C"))));
$search = 'in_array';
var_dump($search(trim(' x '), ['x', 'y'], true), trim(string: 'xxx', characters: 'x'));
var_dump(substr_compare(strtolower('ABC'), 'B', 1, 1, true), strspn(trim(' abc '), 'ab', 0, null));

$last = 'two';
$values = ['one', &$last, 'skip'];
$copy = $values;
$selected = array_filter($values, static function ($value) use (&$values, &$last) {
    if ($value === 'one') {
        callbackFrame();
        $last = 'updated';
        unset($values[2]);
    }
    return $value !== 'skip';
});
$last = 'retained';
var_dump($selected, $values, $copy);
$prefix = '>';
try {
    array_map(static function ($value) use ($prefix) {
        callbackFrame();
        if ($value === 'retained') throw new \RuntimeException($prefix . $value);
        return $prefix . $value;
    }, $selected);
} catch (\RuntimeException $error) {
    echo $error->getMessage(), ' ', $error->getTrace()[1]['function'], "\n";
}

set_error_handler(static function ($level, $message) {
    echo $level, ' ', $message, "\n";
    callbackFrame();
    return true;
});
var_dump(trim('abc', 'z..a'));
var_dump(array_map(static function (&$value) use ($prefix) { return $prefix . $value; }, ['a']));
restore_error_handler();
foreach ([
    static fn() => trim(42),
    static fn() => str_contains('abc', 1),
    static fn() => in_array('x', ['x'], 1),
    static fn() => array_filter(['x'], static fn($v) => true, '1'),
    static fn() => array_map('missing_callback', ['x']),
] as $invalid) {
    try {
        $invalid();
    } catch (\TypeError $error) {
        echo $error->getMessage(), "\n";
    }
}
var_dump(array_map(static fn($v) => $prefix . $v, ['after']));
