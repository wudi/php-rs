<?php
// requires: mbstring
// mb_output_handler() converts to mb_http_output() for text/* mimetypes; the
// mimetype regex is re-read on every handler start; 'pass' disables it.
ob_start();
var_dump(mb_http_output());
var_dump(mb_http_output('EUC-JP'));
var_dump(mb_http_output());

header('Content-Type: text/html');
ob_start('mb_output_handler');
echo "テスト";
ob_end_flush();
var_dump(bin2hex(ob_get_clean()));

// text/html no longer matches: the buffer passes through unchanged
ini_set('mbstring.http_output_conv_mimetypes', 'application');
ob_start('mb_output_handler');
echo "テスト";
ob_end_flush();
var_dump(bin2hex(ob_get_clean()));

// 'pass' is the pseudo-encoding that disables conversion
mb_http_output('pass');
ob_start('mb_output_handler');
echo "\xff";
ob_end_flush();
var_dump(bin2hex(ob_get_clean()));
