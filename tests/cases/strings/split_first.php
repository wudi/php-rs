<?php
namespace SplitFirst;

function first($s) { return explode('=', $s)[0]; }
function raw($s) { return rawurldecode(explode('=', $s)[0]); }
function form($s) { return \urldecode(\explode('=', $s)[0]); }
function size($s) { return strlen(explode('=', $s)[0]); }
function other($s) { return rawurldecode(explode('=', $s)[1]); }
function multi($s) { return \explode('==', $s)[0]; }
function zero($s) { return \explode("\0", $s)[0]; }
function take(&$s) { return ++$s; }
function passed($s) { return take(explode('=', $s)[0]); }
function alias(&$s) { return [explode('=', $s)[0], urldecode(explode('=', $s)[0]), $s]; }

for ($i = 0; $i < 256; ++$i) {
    $s = $i . '+%41=2=3';
    first($s); raw($s); form($s); size($s); other($s); multi($s); zero($s); passed('123=4');
}
foreach (['', '=', '===', 'plain', "a\0b=c", '+=', 'x%3D+y=a', '%2=f', '%00=%f',
          str_repeat('=', 128), str_repeat('x', 127) . '=', str_repeat('y', 128) . '=', 42, false] as $s) {
    echo bin2hex(first($s)), ',', bin2hex(raw($s)), ',', bin2hex(form($s)), ',', size($s), "\n";
    echo bin2hex(multi($s)), ',', bin2hex(zero($s)), "\n";
}
$s = str_repeat('x', 10);
$t = first($s);
debug_zval_dump($s, $t);
$t[0] = 'X';
var_dump($s, $t, first('a=b'), other('a=%20=2'), passed('123=4'));
$s = 'a+b=c';
var_dump(alias($s), $s);
class Text {
    public function __toString(): string { echo "converted\n"; return 'a+b=c'; }
}
var_dump(first(new Text), form(new Text));
try { raw([]); } catch (\TypeError $e) { echo $e->getMessage(), "\n"; }
try { \explode('', $s)[0]; } catch (\ValueError $e) { echo $e->getMessage(), "\n"; }
var_dump(\explode(string: $s, separator: '=')[0], \explode('=', $s, 1)[0]);
if (true) {
    function explode($sep, $s) { return ['local', $s]; }
    function rawurldecode($s) { return 'local-' . $s; }
}
function shadowed($s) { return rawurldecode(explode('=', $s)[0]); }
for ($i = 0; $i < 128; ++$i) $v = shadowed($s);
var_dump($v, first($s), raw($s), form($s));
