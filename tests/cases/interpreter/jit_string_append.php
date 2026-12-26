<?php
class AppendSource {
    public function __construct(public $value) {}
    public function render($prefix, $suffix) {
        $output = $prefix;
        $copy = $output;
        $output .= $suffix;
        $output .= $this->value;
        $output .= "\0\xff";
        $output .= substr($prefix, 1);
        $output .= $output;
        $used = ($output .= '!');
        return [bin2hex($copy), bin2hex($suffix), bin2hex($output), $used === $output];
    }
}
function appendParts($list) {
    $s = '';
    foreach ($list as $v) $s .= $v;
    return $s;
}
function appendAliased(&$s, &$suffix) {
    $s .= $suffix;
    $suffix .= ':';
    $s .= $suffix;
    return $s;
}
function appendOrThrow($obj) {
    $s = 'before';
    try {
        $s .= $obj->value;
    } catch (RuntimeException $e) {
        echo $e->getMessage(), "\n";
    }
    return $s;
}
class ThrowingSuffix {
    public function __toString(): string { throw new RuntimeException('conversion'); }
}
$o = new AppendSource('xy');
for ($i = 0; $i < 180; ++$i) {
    $input = str_repeat(chr($i), 3);
    $result = $o->render($input, $input);
    $parts = appendParts([$input, 'x', 'y']);
    $v = 'a';
    $w = 'b';
    appendAliased($v, $w);
    appendOrThrow($o);
}
var_dump($result, bin2hex($parts), $v, $w);
var_dump($o->render('', ''), $o->render('a', 'b'), $o->render("a\0", "\xff"));
var_dump(appendParts(['a', 42, false, 'b', null, 'c']), appendAliased($v, $v));
$o->value = new ThrowingSuffix;
var_dump(appendOrThrow($o));
$o->value = null;
var_dump(appendOrThrow($o));
