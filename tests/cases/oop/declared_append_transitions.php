<?php
// Reuse each instruction across guard hits, misses and a return to ordinary storage.
class AppendState {
    public array $items = [];
    public function add($v) { $this->items[] = $v; }
}
class SetterState { public private(set) array $items = [1]; }
class FrozenState { public function __construct(public readonly array $items = [1]) {} }
class HookState {
    public array $storage = [1];
    public array $items { &get { echo "hook\n"; return $this->storage; } }
}
class MagicState {
    public array $storage = [1];
    public function &__get($name) { echo "magic $name\n"; return $this->storage; }
}
function appendScalar($o, $value) { $o->items[] = $value; }
function makeScalar($value) { echo "rhs $value\n"; return "v$value"; }
function appendTemp($o, $value) { $o->items[] = makeScalar($value); }
function showState($o) { echo json_encode(get_object_vars($o), JSON_THROW_ON_ERROR), "\n"; }

$o = new AppendState;
foreach ([0, true, 1.5, 's', null, [4], 7] as $v) appendScalar($o, $v);
$copy = $o->items;
appendTemp($o, 7);
appendTemp($o, 8);
unset($o->items[8]);
appendTemp($o, 9);
unset($o->items[1]);
$o->add(10);
echo json_encode($copy), "\n";
showState($o);
$alias =& $o->items;
appendScalar($o, 11);
echo json_encode($alias), "\n";
unset($alias);
$o->items = ['mixed' => 1];
appendTemp($o, 12);
showState($o);
$o->items = [PHP_INT_MAX => 1];
try { appendTemp($o, 13); }
catch (Throwable $e) { echo $e::class, ' ', $e->getMessage(), "\n"; }
showState($o);

$reflection = new ReflectionClass(AppendState::class);
$lazy = $reflection->newLazyGhost(function ($object) {
    echo "initialize\n";
    $object->items = ['initialized'];
});
foreach ([new AppendState, new HookState, new MagicState, $lazy,
          new FrozenState, new SetterState, new AppendState] as $item) {
    foreach ([14, 15] as $i) {
        try { appendTemp($item, $i); }
        catch (Throwable $e) { echo $e::class, ' ', $e->getMessage(), "\n"; }
    }
    showState($item);
}

$o = new AppendState;
$o->add(1);
set_error_handler(function ($level, $message) use ($o) {
    echo "warning $message\n";
    $o->items = [20];
    $o->add(21);
});
try { $o->items[] = $missing; }
finally { restore_error_handler(); }
showState($o);
$f = new Fiber(function () use ($o) { $o->items[] = Fiber::suspend('pause'); });
echo $f->start(), "\n";
$o->items = [22];
$f->resume(23);
echo ($o->items[] = 24), "\n";
showState($o);
