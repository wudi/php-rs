<?php
// A goto from before the try into its finally block.
function foo() {
    goto inside;
    try {
    } finally {
        inside:
        echo "in\n";
    }
}
foo();
