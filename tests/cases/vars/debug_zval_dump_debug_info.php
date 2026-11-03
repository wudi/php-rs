<?php
// A handler's temporary debug array owns its entries, so debug_zval_dump
// counts that reference; a standard property table does not.
class Magic {
    public $p = 1;
    public function __debugInfo() {
        return ['x' => new stdClass, 'list' => [new stdClass]];
    }
}
class Plain {
    public $p = 1;
    public $o;
    public function __construct() {
        $this->o = new stdClass;
    }
}
debug_zval_dump(new Magic);
debug_zval_dump(new Plain);
