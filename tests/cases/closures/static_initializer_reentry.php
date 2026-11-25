<?php
// The initializer releases the last external owner of the executing closure.
// Its static table must stay alive through initialization and the return.
class StaticReentryValue {
    public string $message = 'initialized';
    public function __destruct() { echo "value released\n"; }
}

function initialize_reentry_value() {
    unset($GLOBALS['callback']);
    gc_collect_cycles();
    return new StaticReentryValue();
}

$callback = function () {
    static $value = initialize_reentry_value();
    return $value->message;
};
$weak = WeakReference::create($callback);
echo $callback(), "\n";
var_dump($weak->get());

// A recursive initializer can finish first; its value must win.
$initializing = false;
function initialize_recursive_static() {
    global $initializing;
    if (!$initializing) {
        $initializing = true;
        echo recursive_static(), "\n";
        return 'outer';
    }
    return 'inner';
}
function recursive_static() {
    static $value = initialize_recursive_static();
    return $value;
}
echo recursive_static(), "\n", recursive_static(), "\n";
