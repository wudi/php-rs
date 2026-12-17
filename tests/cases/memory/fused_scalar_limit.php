<?php
// The second invocation has the same argument layout as the first.
// Its allocation failure must still report the call site and stop execution.
ini_set('memory_limit', '8M');
function allocationInsideCall($n) {
    echo json_encode(func_get_args()), "\n";
    return strlen(str_repeat('z', $n));
}
foreach ([8, 12 * 1024 * 1024] as $n) {
    echo allocationInsideCall($n, 32), "\n";
}
echo "unreachable\n";
