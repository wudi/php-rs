<?php
// Exception::__construct writes through property hooks
// (zend_update_property_num_checked); a hook that throws leaves the fields
// already written and aborts the rest.
class MyException extends Exception {
    private bool $modified = false;

    protected $code {
        set($value) {
            if ($this->modified) {
                throw new Exception();
            } else {
                $this->modified = true;
                $this->code = $value;
            }
        }
    }
}

$e = new MyException("foo", 1, new Exception());

try {
    $e->__construct("bar", 2, null);
} catch (Exception) {
}

var_dump($e->getMessage());
var_dump($e->getCode());
var_dump($e->getPrevious()::class);
