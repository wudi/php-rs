<?php
// The limit check fires on the allocation that cannot fit, with the exact
// "(tried to allocate N bytes)" figure, at the allocating opcode.
ini_set('memory_limit', '8M');
$a = str_repeat("x", 20 * 1024 * 1024);
echo "unreachable\n";
