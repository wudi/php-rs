<?php
// Calling a static method on the trait itself is deprecated, and the message
// names the trait. A throwing error handler aborts the call before any
// "undefined method" error (zend_object_handlers.c:2070).
set_error_handler(function (int $errno, string $errstr) {
    throw new ErrorException($errstr, 0, $errno);
});

trait Foo {
    public static function bar() {
        return 'bar';
    }
    public static function __callStatic($method, $args) {
        return $method;
    }
}

try {
    Foo::bar();
} catch (ErrorException $e) {
    echo $e->getMessage(), "\n";
}

try {
    Foo::missing();
} catch (ErrorException $e) {
    echo $e->getMessage(), "\n";
}

restore_error_handler();
// a class that uses the trait calls it normally
class Uses {
    use Foo;
}
var_dump(Uses::bar());
