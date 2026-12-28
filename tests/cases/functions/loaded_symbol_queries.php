<?php
namespace Symbols;

interface Contract {}
class Base implements Contract {
    private function secret() {}
    public function render(): string { return 'base'; }
}
class Child extends Base {
    public function render(): string { return 'child'; }
    public function aVeryLongMethodNameThatExceedsTheShortLookupBufferAndRequiresMoreThanSixtyFourBytes() {}
}

function inspect($subject, $method): array {
    return [method_exists($subject, $method), is_a($subject, Base::class, true),
        is_subclass_of($subject, Contract::class, true), is_subclass_of($subject, Child::class, true)];
}

$child = new Child;
$name = '\\sYMBOLs\\ChilD';
for ($i = 0; $i < 120; ++$i) {
    inspect($child, 'RENDER');
    inspect($name, 'secret');
}
foreach ([$child, $name, new Base, Base::class] as $subject) {
    foreach (['ReNdEr', 'SECRET', 'absent', "render\0suffix",
              'AVeryLongMethodNameThatExceedsTheShortLookupBufferAndRequiresMoreThanSixtyFourBytes'] as $method) {
        var_dump(inspect($subject, $method));
    }
}
$alias = 'Long' . str_repeat('ClassName', 18);
class_alias(Child::class, $alias);
var_dump(inspect(strtoupper($alias), 'render'), is_a($name, Base::class, false));
var_dump(class_exists($name, false), interface_exists('\\SYMBOLS\\contract'), class_exists(Contract::class));
var_dump(function_exists('\\SYMBOLS\\INSPECT'), function_exists('\\STRLEN'), function_exists('unknown_fn'));
spl_autoload_register(static function ($class) {
    echo "load $class\n";
    class_alias(Child::class, $class);
});
var_dump(class_exists('FutureChild', false), method_exists('FutureChild', 'render'), class_exists('futurechild'));
var_dump(method_exists(static fn() => 1, '__invoke'));
$items = new \ArrayObject(['x' => 1]);
$items->offsetSet('y', 2);
var_dump($items->offsetGet('y'), $items->count());
