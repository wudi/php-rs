<?php
// Positional calls with an arity-dependent parser must retain their
// internal frame during conversion, reentry and exception unwinding.
class Translation {
    public function __construct(private bool $fail) {}
    public function __toString(): string {
        echo debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS, 2)[1]['function'], "\n";
        if ($this->fail) {
            throw new RuntimeException('conversion failed');
        }
        return strtr('xx', ['x' => 'a']);
    }
}
function translate($from, $to) {
    return strtr('abcd', $from, $to);
}
for ($i = 0; $i < 100; ++$i) {
    translate('ab', 'xy');
}
foreach ([new Translation(false), new Translation(true), [], 'a'] as $from) {
    try {
        var_dump(translate($from, 'z'));
    } catch (Throwable $e) {
        echo $e->getMessage(), "\n";
    }
}
// An omitted UNKNOWN default must remain absent. Repeat after parser errors.
$values = [3 => null, 'k' => 1];
foreach ([[$values], [], [1], [$values, null], [$values, 1, false, 1], [$values]] as $args) {
    try {
        var_dump(array_keys(...$args));
    } catch (Throwable $e) {
        echo $e->getMessage(), "\n";
    }
}
var_dump(sscanf('12 34', '%d %d', $a, $b), $a, $b);
var_dump(strtr(string: 'xyz', from: ['y' => 'a']));
