<?php
// Leaving a finally block is a compile error at every nesting level: the
// innermost finally's range is checked first.
function foo() {
    try {
        try {
        } finally {
            goto out;
        }
    } finally {
    }
out:
    echo "reached\n";
}
foo();
