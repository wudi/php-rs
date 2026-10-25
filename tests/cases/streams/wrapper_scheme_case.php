<?php
// php_stream_locate_url_wrapper looks a scheme up verbatim, then lowercased
// (streams.c:2035): a mixed-case registration is reachable only by its exact
// case, and unregister is case-sensitive too.
class V
{
    public $context;
    public function stream_open($p, $m, $o, &$op) { return true; }
    public function url_stat($p, $f) { return []; }
}
var_dump(stream_wrapper_register("SPLtest", "V"));
var_dump(file_exists("SPLtest://a"));
var_dump(file_exists("spltest://a"));
var_dump(stream_wrapper_unregister("spltest"));
var_dump(stream_wrapper_unregister("SPLtest"));
