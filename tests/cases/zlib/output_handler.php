<?php
// requires: zlib
// ob_gzhandler on the command line: no Accept-Encoding header arrives, so
// the handler declines (zlib.c php_zlib_output_encoding) and the buffer
// passes through unchanged.
var_dump(ob_gzhandler("x", PHP_OUTPUT_HANDLER_START));
var_dump(ob_start("ob_gzhandler"));
var_dump(ob_start("ob_gzhandler"));
echo "hi\n";
var_dump(zlib_get_coding_type());
var_dump(ob_get_clean());
var_dump(zlib_get_coding_type());
// zlib.output_compression switches the buffer on, but CLI still has no
// Accept-Encoding, so nothing is encoded
ini_set("zlib.output_compression", "1");
var_dump(ini_get("zlib.output_compression"));
var_dump(zlib_get_coding_type());
