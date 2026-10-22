<?php
// Small allocations only trip the limit when a new chunk is needed, and the
// reported size is the page run the allocator asked for.
ini_set('memory_limit', '3M');
$keep = [];
for ($i = 0; $i < 100; $i++) {
    $keep[] = str_repeat("x", 100000);
}
echo "unreachable\n";
