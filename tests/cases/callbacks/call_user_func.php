<?php
// call_user_func / call_user_func_array: all callable forms
function twice($x) { return $x * 2; }
echo call_user_func('twice', 21), "\n";
echo call_user_func(function($a){ return $a + 1; }, 41), "\n";
class M { static function s($v) { return "s$v"; } function m($v) { return "m$v"; } }
echo call_user_func(['M', 's'], 1), "\n";
$o = new M();
echo call_user_func([$o, 'm'], 2), "\n";
echo call_user_func_array('twice', [10]), "\n";
echo call_user_func_array([$o, 'm'], [3]), "\n";
echo call_user_func('M::s', 4), "\n";
// string builtin arg coercion (weak typing)
var_dump(strlen(123), strtoupper(456), strrev(789), ucfirst(123));
var_dump(str_repeat("ab", 3), str_repeat("a", 2.9));
// exceptions inside call_user_func propagate
function boom() { throw new Exception("b"); }
try { call_user_func('boom'); } catch (Exception $e) { echo "caught ", $e->getMessage(), "\n"; }
