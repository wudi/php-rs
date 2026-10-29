<?php
// A goto out of a loop that contains a finally still runs the finally
// (zend_resolve_goto_label keeps the FAST_CALL), then lands on the label.
function f() {
    foreach ([1, 2] as $v) {
        echo "($v)";
        try {
            goto out;
        } finally {
            echo "[F]";
        }
        out:
        echo "[x]";
    }
    echo "\n";
}
f();
