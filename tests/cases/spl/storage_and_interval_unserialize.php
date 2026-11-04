<?php
// SplObjectStorage::unserialize counts entries from the `x:` prefix. A
// negative count bails out before the ';' is consumed, so the reported offset
// is one byte before the cursor (spl_observer.c:928 `--p`).
try {
    var_dump(unserialize('C:16:"SplObjectStorage":25:{x:i:-9223372036854775808;}'));
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}

// DateInterval::__wakeup reads a member only when the value's type is at most
// IS_STRING. A `R:` entry leaves an IS_REFERENCE in the table, so the field
// keeps its -1 default rather than the referenced value.
$data = unserialize('a:2:{i:0;O:12:"DateInterval":1:{s:1:"y";R:1;}i:1;i:2;}');
var_dump($data[0]->y, $data[0]->m, $data[1]);
