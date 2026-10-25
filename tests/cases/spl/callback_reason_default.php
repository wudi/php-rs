<?php
// zend_fcall_info_init's error for a non-string, non-array callback
try {
    new CallbackFilterIterator(new ArrayIterator([]), null);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
try {
    new CallbackFilterIterator(new ArrayIterator([]), []);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
