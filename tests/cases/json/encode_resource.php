<?php
// json_encoder.c:682: an unsupported type writes nothing, and only
// JSON_PARTIAL_OUTPUT_ON_ERROR substitutes "null"
$r = fopen(__FILE__, "r");
var_dump(json_encode($r));
var_dump(json_last_error(), json_last_error_msg());
var_dump(json_encode($r, JSON_PARTIAL_OUTPUT_ON_ERROR));
var_dump(json_last_error(), json_last_error_msg());
var_dump(json_encode([1, $r], JSON_PARTIAL_OUTPUT_ON_ERROR));
var_dump(json_last_error());
fclose($r);
