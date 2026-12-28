<?php
declare(strict_types=1);

class Edge {
    public ?Edge $peer = null;
    public ?Edge $link = null;
    public int $count = 0;

    function connect($other, $target) {
        $other->link = $target;
        $other->peer->link = $target;
    }
    function incrementPeer($n) {
        $this->peer->count = $n;
    }
}
class LeftEdge extends Edge {}
class RightEdge extends Edge {}
class LoggedEdge extends Edge {
    public ?Edge $link {
        set {
            echo "set ", get_debug_type($value), "\n";
            $this->link = $value;
        }
    }
}

$a = new LeftEdge;
$b = new RightEdge;
$a->peer = $b;
$b->peer = $a;
for ($i = 0; $i < 250; $i++) {
    $source = $i % 2 ? $a : $b;
    $a->connect($source, $source);
    $source->incrementPeer($i);
}
var_dump($a->link === $a, $b->link === $a, $a->count, $b->count);

$a->peer = new LoggedEdge;
$a->connect($a, $b);
var_dump($a->peer->link === $b);
$a->peer = $b;
$alias = &$b->link;
$a->connect($a, null);
var_dump($alias);
$count = &$b->count;
$a->incrementPeer(42);
var_dump($count);
try {
    $a->incrementPeer('43');
} catch (TypeError $e) {
    echo "type error\n";
}
var_dump($count);
$a->peer = $a;
$a->incrementPeer(75);
var_dump($a->count);

class ForeignEdge {
    public $peer;
    public $link;
}
$foreign = new ForeignEdge;
$foreign->peer = new ForeignEdge;
$a->connect($foreign, 9);
var_dump($foreign->link, $foreign->peer->link);
