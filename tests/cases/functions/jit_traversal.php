<?php
// Warm the first call with one receiver class and leave the other sites cold.
function visit($node, $value, $again) {
    $result = $node->read($value);
    if ($again) $result += $node->read($value) + $node->offset();
    return [$result, $value];
}
class LeafReader {
    public function offset() { return 0; }
    public function read($n) { return $n + 1; }
}
class OtherReader extends LeafReader {
    public function offset() { return 3; }
    public function read($n) { return $n * 2; }
}
class ShortReader {
    public function offset() { return 7; }
    public function read() { return 9; }
}
class RefReader {
    public function offset() { return 2; }
    public function read(&$n) { return ++$n; }
}
class MagicReader {
    public function __call($name, $args) { return $name === 'offset' ? 5 : $args[0] - 1; }
}
$leaf = new LeafReader();
for ($i = 0; $i < 200; ++$i) visit($leaf, $i, false);
foreach ([new OtherReader(), new ShortReader(), new RefReader(), new MagicReader()] as $reader) {
    var_dump(visit($reader, 4, true));
}

class Branch {
    public ?Branch $next = null;
    public ?Branch $previous = null;
    public array $items = [];
    public function link($child) { $this->next = $this->previous = $child; }
    public function detach() { $this->previous->next = $this->next; }
    public function push($item) { $this->items[] = $item; }
    public function snapshot() { return $this->items; }
}
class HookBranch extends Branch {
    public ?Branch $next {
        set { echo "set\n"; $this->next = $value; }
    }
}
$stack = new Branch();
$items =& $stack->items;
$index = [];
$record = static function ($key, $node) use (&$index) { $index[$key] = $node; };
for ($i = 0; $i < 200; ++$i) {
    $previous = new Branch();
    $node = new Branch();
    $previous->link($node);
    $node->previous = $previous;
    $node->next = new Branch();
    $node->detach();
    $stack->push($i);
    $snapshot = $stack->snapshot();
    $record($i, $previous->next);
}
$stack->push(200);
var_dump($previous->previous === $node, $index[199] === $node->next,
    count($items), count($snapshot), count($index));
$copy = $index;
$index[199] =& $alias;
$record(199, $node);
var_dump($alias === $node, $copy[199] === $node->next);
$node->previous = new HookBranch();
$node->detach();
var_dump($node->previous->next === $node->next);
$node->previous = $node;
$node->detach();
var_dump($node->next === $copy[199]);
$items = [PHP_INT_MAX => 1];
try { $stack->push(2); } catch (Error $e) { echo $e->getMessage(), "\n"; }
var_dump($items);

// A final release must observe the committed write, even when it throws.
class ReleasingBranch extends Branch {
    public function __destruct() { throw new Exception('released'); }
}
$node->previous = new Branch();
$node->previous->next = new ReleasingBranch();
try { $node->detach(); } catch (Exception $e) { echo $e->getMessage(), "\n"; }
var_dump($node->previous->next === $node->next);
