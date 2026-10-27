<?php
// parse_ini_file: an empty path is a ValueError (basic_functions.c:2504), and
// the file goes through zend_stream_fixup, so a data:// URL needs
// allow_url_include like an include does (zend_stream.c:137).
function t($label, $fn) {
    echo $label, ": ";
    try { var_dump($fn()); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
}
t("empty", fn() => parse_ini_file(""));
t("missing", fn() => parse_ini_file(__DIR__ . "/nope.ini"));
t("data", fn() => parse_ini_file("data://text/plain,a=1"));
