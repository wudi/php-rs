<?php
// Exercise the guarded declared-property append and its fallback cases.
class AppendBox {
    public array $items = [];
    public readonly array $frozen;
    public function __construct() { $this->frozen = [0]; }
    public function add($v) { $this->items[] = $v; }
    public function frozenAdd() { try { $this->frozen[] = 1; } catch (Throwable $e) { echo get_class($e), "\n"; } }
}
$b = new AppendBox;
$b->add(1); $b->add('x'); $b->add(2.5); var_dump($b->items);
$alias =& $b->items; $b->add(3); var_dump($alias);
$b->items = []; for ($i = 0; $i < 12; ++$i) { $b->add($i); } var_dump(count($b->items), $b->items[11]);
$b->frozenAdd();

class MagicAppend {
    public array $known = [];
    public function __set($name, $value) { echo "magic:$name:$value\n"; }
}
$m = new MagicAppend; $m->known[] = 7; $m->missing[] = 8; var_dump($m->known);

class TypedAppend { public int $value; }
$t = new TypedAppend;
try { $t->value[] = 1; } catch (Throwable $e) { echo get_class($e), "\n"; }
