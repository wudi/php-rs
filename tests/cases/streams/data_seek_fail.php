<?php
// a data:/php://temp seek delegates to the inner memory stream with SEEK_SET,
// which streams.c:1438 rejects before the op: the position stays put. A
// php://memory stream itself resets it (memory.c:149).
foreach (["data:,012345", "php://temp", "php://memory"] as $url) {
    $f = fopen($url, "r+");
    if (str_contains($url, "temp")) {
        fwrite($f, "012345");
    }
    fseek($f, 2, SEEK_SET);
    var_dump($url, fseek($f, -10, SEEK_CUR), ftell($f), fgetc($f));
}
