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

// A cached unary callback can omit a string cast only on strings. Preserve
// the conversion point and observe writes to later references.
$decode = static fn($v): string => urldecode((string) $v);
$lower = static fn(string $v): string => strtolower($v);
for ($i = 0; $i < 128; ++$i) {
    array_map($decode, ['a+b', 'c%2Bd']);
    array_map($lower, ['ALPHA', 'beta']);
}
class ChangeNext {
    public function __construct(private string &$next) {}
    public function __toString(): string {
        $this->next = 'changed+later';
        return 'object%21';
    }
}
$next = 'before';
var_dump(array_map($decode, ['x+y', new ChangeNext($next), &$next, 123]));
var_dump(array_map($lower, ['name' => 'ONE', 8 => 'TWO', 'unchanged']));
$local = static fn($v): string => rawurldecode((string) $v);
var_dump(array_map($local, ['%21', '%22']));
try {
    array_map(static fn($v): int => urldecode((string) $v), ['42', 'x']);
} catch (\TypeError $e) {
    echo "return type error\n";
}
