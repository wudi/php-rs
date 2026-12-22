<?php
function inspect_extra($value, $key) {
    $closure = static function ($item) { return [func_num_args(), func_get_arg(0), func_get_arg(1), func_get_args()]; };
    return $closure($value, $key);
}
var_export(inspect_extra('v', 'k')); echo "\n";
$trace = static function ($value) { return [func_num_args(), func_get_args(), (new ReflectionFunction($GLOBALS['trace']))->getNumberOfParameters()]; };
var_export($trace(1, 2)); echo "\n";
function invoke_direct($callable, $value, $key) { return $callable($value, $key); }
var_export(invoke_direct($trace, 'a', 'b')); echo "\n";
$fused = static function ($value) { return [func_num_args(), func_get_args()]; };
for ($i = 0; $i < 3; $i++) { var_export($fused("value$i", "key$i")); echo "\n"; }
$method = new class { function run($value) { return [func_num_args(), func_get_args()]; } };
var_export($method->run('m', 'n')); echo "\n";
$none = static function () { return [func_num_args(), func_get_args()]; };
var_export($none('zero', 'extra')); echo "\n";
$typed = static function (string $value) { $local = 'local'; return [$local, func_num_args(), func_get_args()]; };
var_export($typed(...['x', 'y'])); echo "\n";
$backtrace = static function ($value) { return [count(debug_backtrace()), func_num_args(), func_get_args()]; };
var_export($backtrace('trace', 'extra')); echo "\n";
$ref = 4; $byref = static function (&$value) { $value += 3; return func_get_args(); };
var_export($byref($ref, 'extra')); echo " ref=$ref\n";
try { $throws = static function ($x) { throw new Exception('boom:' . $x); }; $throws('e', 'ignored'); }
catch (Throwable $e) { echo get_class($e), ':', $e->getMessage(), "\n"; }
class ExtraFinalizer { function __construct(public string $id) {} function __destruct() { echo "finalize:", $this->id, "\n"; } }
$final = static function ($x) { return func_get_args(); }; var_export($final(new ExtraFinalizer('f'), 'tail')); echo "\n";
$fiber = new Fiber(static function ($x) { Fiber::suspend([func_num_args(), func_get_args()]); return func_get_args(); });
var_export($fiber->start('fiber', 'tail')); echo "\n"; var_export($fiber->resume()); echo "\n";

function fused_extra_probe() { return debug_backtrace()[1]['args'] ?? []; }
function fused_extra_function($value) { return [fused_extra_probe(), $local ?? 'unset']; }
$fused_extra_closure = static function ($value) { return [fused_extra_probe(), $local ?? 'unset']; };
$fused_extra_object = new stdClass;
$fused_extra_ref = 7;
foreach ([['s', 'x'], [['a'], 'x'], [$fused_extra_object, 'x'], [3, 'x'], [&$fused_extra_ref, 'x']] as [$value, $extra]) {
    var_export(fused_extra_function($value, $extra)); echo "\n";
    var_export($fused_extra_closure($value, $extra)); echo "\n";
}
