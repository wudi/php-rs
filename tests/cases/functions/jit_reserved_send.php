<?php
function combine($id, $part, $length, $last) {
    if ($last === 'inspect') return debug_backtrace(0, 1)[0]['args'];
    return "$id:$part:$length:$last";
}
function joinParts($f, $id, $parts, $tail) {
    return $f($id, $parts['part'] ?? 'default', strlen($tail), $tail . '!');
}
function byReference($id, &$part, $length, $last) { $part = 'wrong'; }
function fromCaller($f, $s) {
    return call_user_func($f, 1, $s . '!', strlen($s), $s . '?');
}
function inspectArgs($x) {
    return combine($x, $x + 1, $x + 2, $x > 0 ? 'inspect' : 'ordinary');
}
class SendToken {
    function __construct(public $id) {}
    function __destruct() { if ($this->id < 0) echo "release $this->id\n"; }
}
function later($x) {
    if ($x < 0) throw new Exception('later');
    return $x + 1;
}
function takeToken($n, $token, $later) { return $token->id + $later; }
function duringSend($n) {
    return takeToken($n, new SendToken($n), later($n));
}
for ($i = 0; $i < 100; ++$i) {
    joinParts('combine', $i, ['part' => 'a'], 'word');
    inspectArgs(-1);
    fromCaller('combine', 'x');
    duringSend($i);
}
var_dump(joinParts('combine', 3, [], 'abc'), joinParts('combine', 5, ['part' => '0'], ''));
var_dump(inspectArgs(2), fromCaller('combine', 'hello'));
try { joinParts('byReference', 1, [], 'abc'); } catch (Error $e) { echo $e->getMessage(), "\n"; }
set_error_handler(static function ($level, $message) { echo $message, "\n"; });
fromCaller('byReference', 'test');
restore_error_handler();
try { duringSend(-1); } catch (Exception $e) { echo $e->getMessage(), "\n"; }
var_dump(duringSend(15));
