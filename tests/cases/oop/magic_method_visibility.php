<?php
// A non-public magic method still compiles, with a warning naming the class
// and method (API.c:2801). Only the methods PHP checks warn.
class Priv {
    private function __unset($a) {}
    protected function __invoke() {}
}
class Sub extends Priv {
    protected function __sleep() {}
}
// __destruct and __construct are not part of the public-visibility check
class Dtor {
    private function __destruct() {}
}
echo "done\n";
