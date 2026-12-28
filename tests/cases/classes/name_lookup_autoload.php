<?php
interface TestContract {}
trait TestMixin {}
enum TestKind { case A; }
class TestBase implements TestContract {}
class_alias(TestBase::class, 'TestAlias');
foreach (['TestContract', 'TestMixin', 'TestKind', '\\testAlias', 'MissingName'] as $name) {
    var_dump(class_exists($name, false), interface_exists($name, false),
             enum_exists($name, false), trait_exists($name, false));
}
spl_autoload_register(function ($name) {
    echo "load $name\n";
    if ($name === 'TestChild') {
        class TestChild extends TestBase {}
    }
});
$target = implode('', ['Test', 'Alias']);
var_dump(is_a('TestChild', $target), is_subclass_of('TestChild', $target));
$child = new TestChild();
var_dump(is_a($child, 'TestContract'), is_a($child, 'Unloaded'),
         is_subclass_of($child, get_class($child)), class_exists('StillMissing'));

$long = str_repeat('LongAlias', 20);
class_alias(TestBase::class, $long);
var_dump(class_exists($long, false), is_subclass_of($child, $long));
