<?php
// A nested call that throws while its frame is freed never hands its return
// value to the caller, so its destructor runs before the exception is caught.
class Value {
    public function __destruct() { echo "Value::__destruct\n"; }
}
class ThrowOnFree {
    public function __destruct() { throw new Exception("freeing"); }
}
class Container {
    public $hooked {
        get {
            $local = new ThrowOnFree();
            return new Value();
        }
    }
}
echo "hook: ";
try {
    $c = new Container;
    $x = $c->hooked;
} catch (Throwable $e) {
    echo $e->getMessage(), "\n";
}
function f() {
    $local = new ThrowOnFree();
    return new Value();
}
echo "direct: ";
try {
    f();
} catch (Throwable $e) {
    echo $e->getMessage(), "\n";
}
echo "done\n";
