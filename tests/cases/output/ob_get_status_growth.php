<?php
// `handler->buffer.size` is the real capacity, grown in whole
// PHP_OUTPUT_HANDLER_INITBUF_SIZE steps (main/output.c:887), not the initial
// chunk size.
ob_start();
$seen = [];
$last = 0;
for ($i = 1; $i <= 200; $i++) {
    echo str_repeat("x", 924);
    $s = ob_get_status()['buffer_size'];
    if ($s !== $last) {
        $seen[$i] = $s;
        $last = $s;
    }
}
$used = ob_get_status()['buffer_used'];
ob_end_clean();
var_dump($seen, $used);
