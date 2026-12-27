<?php
// A hit must reproduce the offset and capture bytes, never a previous array.
function scanUtf($pattern, $subject, $start) {
    $rc = preg_match($pattern, $subject, $m, PREG_OFFSET_CAPTURE | PREG_UNMATCHED_AS_NULL, $start);
    return [$rc, $m, preg_last_error()];
}

foreach (['~(?<letter>é|ê)(!)?~u', '~(*NO_JIT)(?<letter>é|ê)(!)?~u'] as $re) {
    $a = str_repeat('.', 96);
    $b = $a;
    $a = substr_replace($a, "é!", 14, 3);
    $b = substr_replace($b, "ê.", 14, 3);
    for ($i = 0; $i < 120; ++$i) {
        scanUtf($re, $a, 0);
    }
    foreach ([$a, $b, str_repeat('.', 96), $a, $b, $b] as $s) {
        foreach ([0, 14, 15, 16, 0] as $offset) {
            var_dump(scanUtf($re, $s, $offset));
        }
        var_dump(preg_replace($re, '*', $s, -1, $n), $n);
    }
    foreach (["é", "é\xff", "é\xff", "é", "é"] as $s) {
        var_dump(preg_match($re, $s), preg_last_error());
        var_dump(preg_replace_callback($re, fn($m) => $m['letter'] . '!', $s), preg_last_error());
    }
}
