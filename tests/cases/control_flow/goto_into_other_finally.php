<?php
// A goto from one finally block into another try's finally block.
function foo() {
    try {
    } finally {
        goto b;
    }
    try {
    } finally {
        b:
        echo "b\n";
    }
}
foo();
