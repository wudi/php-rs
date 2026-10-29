<?php
// http_build_query: nesting prefixes, object visibility, enums, guards.
class Vars {
    public $public = "input";
    protected $protected = "hello";
    private $private = "world";
    function own() { return http_build_query($this); }
}

$o = new Vars();
var_dump(http_build_query($o));
var_dump($o->own());
var_dump(http_build_query(['a' => ['b' => 1, 'c' => [2, 3]], 'd' => 'x+y'], 'p_', ';'));
var_dump(http_build_query(['x' => 1E+14, 'y' => null, 'z' => STDIN]));
var_dump(http_build_query(['a b' => 'c d'], '', null, PHP_QUERY_RFC3986));

$o2 = new Vars();
$o2->public = $o2;
var_dump(http_build_query($o2));

enum Suit: string { case Hearts = 'H'; }
enum Unit { case A; }
var_dump(http_build_query(['s' => Suit::Hearts]));
try {
    http_build_query(Unit::A);
} catch (TypeError $e) {
    echo $e::class, ': ', $e->getMessage(), "\n";
}
