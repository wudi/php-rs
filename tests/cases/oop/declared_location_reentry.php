<?php
class DeclaredLocationTarget {
    public array $items = [];
    public string $text = 'start';
    public mixed $value = null;
    public ?int $nullable;
    public array $hooked = [] {
        &get { return $this->hooked; }
    }
}
$object = new DeclaredLocationTarget;
set_error_handler(static function (int $level, string $message) use ($object): bool {
    echo $message, "\n";
    $object->items = ['handler' => 11];
    return true;
});
$object->items[1.5]['leaf'] = 23;
restore_error_handler();
var_dump($object->items);

set_error_handler(static function (int $level, string $message) use ($object): bool {
    echo $message, "\n";
    $object->text = 'replacement';
    return true;
});
$object->text .= [];
restore_error_handler();
var_dump($object->text);
$items =& $object->items;
$object->items['handler'] += 2;
$nullable =& $object->nullable;
var_dump($items, $nullable);
$object->hooked[] = 7;
var_dump($object->hooked);

class DeclaredLocationCleanup {
    public function __construct(private WeakReference $target) {}
    public function __destruct() {
        $object = $this->target->get();
        var_dump($object->value);
        $object->value = 'cleanup';
    }
}
$object->value = new DeclaredLocationCleanup(WeakReference::create($object));
$object->value = 'replacement';
var_dump($object->value);

$class = new ReflectionClass(DeclaredLocationTarget::class);
$ghost = $class->newLazyGhost(static function (DeclaredLocationTarget $object): void {
    $object->items = ['ghost' => []];
});
$ghost->items['ghost'][] = 1;
var_dump($ghost->items);
$proxy = $class->newLazyProxy(static fn() => new DeclaredLocationTarget);
$proxy->items['proxy'] = 2;
$proxyItems =& $proxy->items;
$proxyItems['bound'] = 3;
var_dump($proxy->items);

$property = new ReflectionProperty(DeclaredLocationTarget::class, 'items');
$property->setRawValue($object, ['raw' => []]);
$object->items['raw'][] = 4;
var_dump($object->items);
