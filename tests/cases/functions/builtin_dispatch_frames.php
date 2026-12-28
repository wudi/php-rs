<?php
// Use the same call site for exact, coerced and rejected inputs.
function occurrences($text, $offset) {
    return substr_count($text, ',', $offset);
}
class TraceText {
    public function __toString(): string {
        $caller = debug_backtrace(0, 2)[1];
        var_dump($caller['function'], count($caller['args']), $caller['line']);
        return implode(',', ['x', 'y', 'z']);
    }
}
for ($i = 0; $i < 160; ++$i) {
    occurrences('a,b,c', 0);
}
foreach ([['a,b,c', 1], [new TraceText, '2'], ['a,b,c', []], ['a,b', 0]] as [$text, $offset]) {
    try {
        var_dump(occurrences($text, $offset));
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}

// Direct results, captured callbacks, exception unwinding and writable outputs.
parse_str('a=2&b=4', $input);
$step = 3;
$map = function ($value) use ($step) {
    $frame = debug_backtrace(0, 2)[1];
    var_dump($frame['function'], count($frame['args']));
    return $step + $value;
};
var_dump(array_map(null, $input), array_map($map, $input));
var_dump(array_filter($input, fn($v) => $v > $step));
try {
    array_map(static fn($v) => throw new RuntimeException($v), $input);
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
var_dump(preg_replace_callback('/[a-z]/', fn($m) => strtoupper($m[0]), 'a2b', -1, $count), $count);

// Nonliteral defaults, UNKNOWN gaps, scoped handlers and arity errors.
$box = new ArrayObject(flags: ArrayObject::ARRAY_AS_PROPS);
$box->append('kept');
var_dump($box->count(), $box->getArrayCopy(), array_keys($input));
foreach ([
    fn() => array_keys($input, strict: true),
    fn() => substr_count('abc'),
    fn() => substr_count('abc', 'a', 0, 1, 2),
    fn() => $box->append(),
    fn() => $box->count(1),
] as $probe) {
    try {
        $probe();
    } catch (ArgumentCountError $e) {
        echo $e->getMessage(), "\n";
    }
}
var_dump(substr_count('a,b,c', ',', length: 3), $box->count());

// Reuse a dynamic call site across plain and custom argument parsers.
function dispatchWith($fn, ...$args) {
    return $fn(...$args);
}
var_dump(dispatchWith('substr_count', 'x,x', ','), dispatchWith('strtr', 'xx', ['x' => 'a']));
var_dump(dispatchWith('call_user_func', fn(...$args) => $args, label: 'forwarded'));
