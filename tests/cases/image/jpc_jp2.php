<?php
// php_getimagetype dispatches JPC to php_handle_jpc and JP2 to php_handle_jp2.
// The JP2 handler skips the codestream's first three bytes, so this wrapper
// finds no SIZ marker; each failure warns through php_error_docref.

// SOC, SIZ, Lsiz/Rsiz, Xsiz/Ysiz, the 24 skipped bytes, Csiz, then one
// (Ssiz, XRsiz, YRsiz) triple per component.
$siz = pack('nn', 41, 0) . pack('NN', 5, 3) . str_repeat("\x00", 24)
    . pack('n', 3) . "\x07\x01\x01" . "\x08\x01\x01" . "\x08\x02\x02";
$jpc = "\xFF\x4F\xFF\x51" . $siz;
var_dump(getimagesize('data://application/octet-stream;base64,' . base64_encode($jpc)));

$box = pack('N', strlen($jpc) + 11) . 'jp2c' . "\x00\x00\x00" . $jpc;
$jp2 = "\x00\x00\x00\x0CjP  \r\n\x87\n" . $box;
var_dump(getimagesize('data://application/octet-stream;base64,' . base64_encode($jp2)));
