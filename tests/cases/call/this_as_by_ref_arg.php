<?php
// zend_compile.c:3852: $this compiles to FETCH_THIS + SEND_VAR_EX, so it can
// be passed to a by-ref parameter. WP_Upgrader::init() does exactly this:
// $this->skin->set_upgrader($this).
class Skin {
    public $upgrader;
    function set_upgrader(&$u) {
        $this->upgrader =& $u;
        echo "by-ref: ", get_class($this->upgrader), "\n";
    }
}
class Upgrader {
    public $skin;
    function __construct() { $this->skin = new Skin(); }
    function init() { $this->skin->set_upgrader($this); }
}
(new Upgrader())->init();

// A by-value parameter still receives the object, not a reference to it.
function by_value($o) { echo "by-value: ", get_class($o), "\n"; }
class Holder {
    function go() { by_value($this); }
}
(new Holder())->go();

// Modifying the object through the stored reference is visible to the caller.
class Counter {
    public $n = 0;
    public $skin;
    function __construct() { $this->skin = new Skin(); }
    function init() { $this->skin->set_upgrader($this); }
}
$c = new Counter();
$c->init();
$c->skin->upgrader->n = 7;
var_dump($c->n);
