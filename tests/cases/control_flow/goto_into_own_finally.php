<?php
// A goto from inside the try (not the finally) into the same finally.
function foo() {
    try {
        goto fin;
    } finally {
        fin:
        echo "own finally\n";
    }
}
foo();
