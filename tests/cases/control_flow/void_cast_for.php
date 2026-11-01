<?php
// GH-18301: (void) is allowed as a for-loop expr, and it must still evaluate
// its operand (it is not a no-op) in all three expression lists.
$count = 0;
function bump() {
    global $count;
    $count++;
    return $count;
}
for ($count = 0, (void)bump(), bump(); (void)bump(), $count < 30; bump(), $count++, (void)bump()) {
    echo $count, "\n";
}
echo "end ", $count, "\n";
