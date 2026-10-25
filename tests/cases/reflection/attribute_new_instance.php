<?php
// ReflectionAttribute::newInstance() constructs the attribute with its
// positional and named arguments; `#[\Deprecated]` is a real internal class.
#[\Attribute]
class WithCtor {
    public function __construct(public string $a = 'd', public ?string $b = null) {}
}
#[\Attribute]
class Boom {
    public function __construct() {
        throw new Exception('Test');
    }
}
class Src {
    #[WithCtor('x', b: 'y')]
    public function m() {}
    #[Boom]
    public function n() {}
}
$m = new ReflectionMethod(Src::class, 'm');
var_dump($m->getAttributes()[0]->newInstance());
function boom() {
    try {
        (new ReflectionMethod(Src::class, 'n'))->getAttributes()[0]->newInstance();
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
        foreach ($e->getTrace() as $f) {
            echo $f['function'], ' @ ', basename($f['file']), ':', $f['line'], "\n";
        }
    }
}
boom();
var_dump(new Deprecated(message: 'm', since: '1.2'));
var_dump(new Deprecated());
var_dump(new NoDiscard('keep'));
var_dump(new Attribute(3));
