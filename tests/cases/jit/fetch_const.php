<?php
// A runtime-defined scalar constant is read by a compiled body. The compiled
// variant persists across the whole process, so the value must not be baked
// into the code: a runtime helper re-reads the VM table each call and deopts
// if the constant's type changed. Repeated calls force JIT entry.
define('FC_INT', 7);
define('FC_BOOL', true);
define('FC_FLOAT', 2.5);
define('FC_STR', 'hello');
function fc($n) {
    if ($n < 0) { return -1; }
    return FC_INT + $n;
}
function fc_bool($n) {
    if ($n === 0) { return 99; }
    return FC_BOOL ? 1 : 0;
}
function fc_str($n) {
    if ($n < 0) { return 'neg'; }
    return FC_STR . $n;
}
$s = 0;
for ($i = 0; $i < 30000; $i++) { $s += fc($i % 5); }
var_dump($s);
$b = 0;
for ($i = 0; $i < 30000; $i++) { $b += fc_bool($i % 2); }
var_dump($b);
$r = '';
for ($i = 0; $i < 30000; $i++) { $r = fc_str($i % 3); }
var_dump($r);
// A constant defined AFTER the function first compiled still resolves: the
// name is looked up at runtime, not captured as a value.
define('FC_LATE', 42);
function fc_late($n) {
    if ($n < 0) { return -1; }
    return FC_LATE + $n;
}
$s2 = 0;
for ($i = 0; $i < 30000; $i++) { $s2 += fc_late($i % 5); }
var_dump($s2);
// true/false/null special constants resolve case-insensitively (lazy_constant)
function fc_special() { return TRUE; }
var_dump(fc_special());
