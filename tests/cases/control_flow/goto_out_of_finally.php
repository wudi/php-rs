<?php
// zend_check_finally_breakout: a goto may not leave its finally block.
function foo() {
    try {
    } finally {
        goto out;
    }
out:
    echo "reached\n";
}
foo();
