<?php
// The same rule for break: leaving the finally block is a compile error.
while (true) {
    try {
    } finally {
        break;
    }
}
echo "after\n";
