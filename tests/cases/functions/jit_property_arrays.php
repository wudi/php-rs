<?php
class PropertyStack {
    public array $items = [];
    public ?int $last = null;
    public int $writes = 0;
    public int $value {
        set {
            ++$this->writes;
            $this->value = $value + 1;
        }
    }
    public function top() { return end($this->items); }
    public function pop() { return array_pop($this->items); }
    public function put($key, $value) { return $this->items[$key] = $value; }
    public function store($value) { return $this->last = $value; }
}
$s = new PropertyStack();
$values =& $s->items;
$values = ['first' => 3, 'hole' => 4, 'last' => 5];
unset($values['hole']);
$snapshot = $values;
$sum = 0;
for ($i = 0; $i < 300; ++$i) {
    $sum += $s->top() + $s->pop();
    $values['last'] = $i;
    $s->value = $i;
    $sum += $s->store($i);
}
var_dump($sum, $s->writes, $s->value, $s->top(), key($values), key($snapshot), $snapshot);
$x = 31;
$values[] =& $x;
var_dump($s->top(), $s->pop(), $x, key($values));
$values = [8, 9];
$values[] =& $values;
$snapshot = $values;
var_dump(count($s->top()), key($values), key($snapshot));
var_dump($s->pop(), $values, key($values));
$values = [];
var_dump($s->top(), $s->pop(), $s->store(null));
$t = new PropertyStack();
for ($i = 0; $i < 300; ++$i) {
    $sum += $t->put('k', $i);
    $translated = strtr('a+b=c', ['+' => '=', '=' => '===']);
}
var_dump($sum, $t->items, $translated, $t->put('k', 'text'));
$alias =& $t->last;
var_dump($t->store('46'), $alias);

class DiscardStack {
    public array $items = [];
    public int $done = 0;
    public function discard() { array_pop($this->items); ++$this->done; }
}
$stack = new DiscardStack();
$items =& $stack->items;
for ($i = 0; $i < 500; ++$i) {
    $items[] = $i;
    $stack->discard();
}
$items[] = new class {
    public function __destruct() { throw new Exception('stop'); }
};
try { $stack->discard(); } catch (Exception $e) { echo $e->getMessage(), "\n"; }
var_dump($stack->done, $items);

// Exercise the same borrow boundary without a compiled property access.
$cycle = [];
$cycle[] =& $cycle;
$cycle[] = 1;
$cycle[] =& $cycle;
var_dump(count(reset($cycle)), next($cycle), count(next($cycle)));
var_dump(prev($cycle), count(prev($cycle)), count(end($cycle)), key($cycle));
$largest = [PHP_INT_MAX => 42];
var_dump(array_pop($largest));
$largest[] = 3;
var_dump(key($largest));
