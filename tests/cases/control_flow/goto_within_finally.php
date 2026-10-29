<?php
// A goto that stays inside its finally block is allowed (finally_goto_003).
function foo() {
    try {
    } finally {
        goto test;
        test:
        echo "inside\n";
    }
}
foo();
echo "okey\n";
