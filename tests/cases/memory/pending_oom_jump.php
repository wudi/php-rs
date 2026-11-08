<?php
// ZEND_VM_SET_OPCODE checks a queued OOM on every taken jump, so the loop
// body and the following output are never reached after the concat trips.
ini_set('memory_limit', '8M');
$a = str_repeat('a', 3 * 1024 * 1024);
$b = $a . $a;
while (true) {
    echo "loop\n";
    break;
}
echo "after\n";
