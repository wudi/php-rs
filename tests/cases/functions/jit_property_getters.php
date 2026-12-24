<?php
class GetterBase {
    private string $text = 'private/';
    public $value = 'base/';
    public function text(): string { return $this->text; }
    public function value(): string { return $this->value; }
    public function raw() { return $this->value; }
}

class GetterChild extends GetterBase {
    public $text = 'shadow/';
}

class GetterOverride extends GetterBase {
    public function value(): string { echo "override\n"; return 'override/'; }
}

class GetterHook extends GetterBase {
    public $value { get { echo "hook\n"; return 'hooked/'; } }
}

function trim_getter($obj) { return rtrim($obj->value(), '/'); }
function private_getter($obj) { return rtrim($obj->text(), '/'); }
function direct_getter($obj) { return $obj->value(); }
function raw_getter($obj) { return $obj->raw(); }

$base = new GetterBase();
$child = new GetterChild();
for ($i = 0; $i < 300; ++$i) {
    trim_getter($base);
    private_getter($child);
    direct_getter($base);
    raw_getter($base);
}
foreach ([$base, $child, new GetterOverride(), new GetterHook()] as $obj) {
    var_dump(trim_getter($obj), private_getter($obj), direct_getter($obj), raw_getter($obj));
}

$ref =& $base->value;
foreach (['changed/', 42, null, [], new stdClass()] as $next) {
    $ref = $next;
    foreach (['trim_getter', 'direct_getter', 'raw_getter'] as $func) {
        try {
            var_dump($func($base));
        } catch (TypeError $e) {
            echo $e->getMessage(), "\n";
        }
    }
}
set_error_handler(static function ($n, $message) { echo $message, "\n"; });
unset($base->value);
try {
    var_dump(trim_getter($base));
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
restore_error_handler();

class ParentScope {
    private $p = 'parent/';
    private function name(): string { return $this->p; }
}
class ChildScope extends ParentScope {
    private $c = 'child/';
    private function name(): string { return $this->c; }
}
class OutsideScope {}

$target = new ChildScope();
foreach ([static fn($obj) => $obj->name(), static fn($obj) => rtrim($obj->name(), '/')] as $read) {
    $parent = $read->bindTo(null, ParentScope::class);
    $child = $read->bindTo(null, ChildScope::class);
    $outside = $read->bindTo(null, OutsideScope::class);
    foreach ([$child, $parent, $child, $outside, $parent] as $bound) {
        $results = [];
        for ($i = 0; $i < 300; ++$i) {
            try {
                $text = $bound($target);
            } catch (Error $e) {
                $text = $e->getMessage();
            }
            $results[$text] = ($results[$text] ?? 0) + 1;
        }
        var_dump($results);
    }
}
