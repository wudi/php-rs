<?php
class FieldGroups {
    public array $rows = [2 => ['a', 'b'], '02' => ['c']];
    private static array $tags = ['ok' => 'a'];
    private static array $uninitialized;
    function join($key) { return implode('/', $this->rows[$key]); }
    function push($key, $tail) { return array_merge($this->rows[$key], $tail); }
    function accept($v) { return '[' . $v . ']'; }
    function nested($key) { return $this->accept(implode('-', $this->rows[$key])); }
    function same($key, $expected) { return $this->rows[$key] === $expected; }
    function tag($key) { return self::$tags[$key] ?? self::$uninitialized[$key] ?? 'none'; }
}
$g = new FieldGroups;
for ($i = 0; $i < 160; ++$i) {
    $a = $g->join(2);
    $b = $g->push('02', ['d']);
    $c = $g->nested('2');
    $d = $g->same(2, ['a', 'b']);
    $e = $g->tag('ok');
}
var_dump($a, $b, $c, $d, $e, $g->tag('missing'));
$g->rows['alias'] =& $g->rows[2];
var_dump($g->nested('alias'), $g->push('alias', ['x']), $g->rows[2]);
set_error_handler(function ($level, $message) { echo $message, "\n"; return true; });
try { $g->join('missing'); } catch (TypeError $e) { echo "type\n"; }
restore_error_handler();
$g->rows[3] = ['k' => 'v', 'j' => 't'];
var_dump($g->same(3, ['j' => 't', 'k' => 'v']), $g->same(3, ['k' => 'v', 'j' => 't']));
$g->rows[3] = [NAN];
var_dump($g->same(3, $g->rows[3]), $g->same(3, [NAN]));
$g->rows[3] = [[1], new stdClass];
var_dump($g->same(3, [[1], new stdClass]));
