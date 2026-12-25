<?php
namespace DecodeCalls;

function raw($s) { return \rawurldecode($s); }
function form($s) { return \urldecode($s); }
function queryKey($pair) { return rawurldecode(explode('=', $pair)[0]); }
function decode($s) {
    return [raw($s), form($s), rawurldecode((string) $s), urldecode($s)];
}
function byReference(&$s) { return [rawurldecode($s), urldecode($s)]; }

foreach (['x+y', 'name%20here', 'a%2Bb+c'] as $input) {
    for ($i = 0; $i < 128; ++$i) {
        decode($input);
        queryKey($input . '=test');
    }
}
foreach (['', '+', '%', '%0', '%00', 'a+%2B%20b', 'unchanged', '%zz%2%4f', "%ff\0%25",
          str_repeat('q', 129) . '%41+', 42, false] as $input) {
    echo implode(',', array_map('bin2hex', decode($input))), "\n";
    echo bin2hex(queryKey($input . '=value')), "\n";
    echo implode(',', array_map('bin2hex', byReference($input))), "\n";
}
debug_zval_dump(raw(''), form(''), form('+'), raw('a'));
$s = str_repeat('a', 7);
$t = raw($s);
debug_zval_dump($s, $t);
$t[0] = 'X';
var_dump($s, $t, \urldecode(string: '+'), \rawurldecode(...['+']));
class Text {
    public function __toString(): string { echo "converted\n"; return 'a+b%21'; }
}
var_dump(raw(new Text), form(new Text));
foreach (['raw', 'form'] as $name) {
    $call = __NAMESPACE__ . '\\' . $name;
    try { $call([]); } catch (\TypeError $e) { echo $e->getMessage(), "\n"; }
}
if (true) {
    function rawurldecode($v) { return 'local:' . $v; }
}
var_dump(queryKey('a%20b=c'), decode('a+b'));
