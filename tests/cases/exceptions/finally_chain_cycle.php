<?php
// zend_exception_set_previous: a finally block that rethrows the in-flight
// exception must not close the chain into a cycle (bug70944).
try {
    $e = new Exception("Foo");
    try {
        throw new Exception("Bar", 0, $e);
    } finally {
        throw $e;
    }
} catch (Exception $e) {
    echo $e->getMessage(), " prev=", var_export($e->getPrevious(), true), "\n";
}

try {
    $e = new Exception("Foo");
    try {
        throw new Exception("Bar", 0, $e);
    } finally {
        throw new Exception("Dummy", 0, $e);
    }
} catch (Exception $e) {
    $c = $e;
    while ($c) {
        echo $c->getMessage(), " ";
        $c = $c->getPrevious();
    }
    echo "\n";
}
