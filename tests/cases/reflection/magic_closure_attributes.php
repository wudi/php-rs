<?php
// zend_get_call_trampoline_func copies __call/__callStatic's attributes and
// deprecated flag onto the closure a magic callable creates
class Clazz {
    #[\Deprecated]
    function __call(string $name, array $params) {
    }

    #[\Deprecated("due to some reason")]
    static function __callStatic(string $name, array $params) {
    }
}

$foo = new Clazz;
foreach ([Closure::fromCallable([$foo, 'test']), $foo->test(...),
          Closure::fromCallable('Clazz::test'), Clazz::test(...)] as $closure) {
    $rc = new ReflectionFunction($closure);
    var_dump($rc->getAttributes()[0]->newInstance());
    var_dump($rc->isDeprecated());
}
