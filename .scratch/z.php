<?php
function id() { $r = fopen(__FILE__, "r"); preg_match('/#(\d+)/', (string)$r, $m); return (int)$m[1]; }
function t($label, $fn) {
    try { var_dump($fn()); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
}
// fresh process: opendir("") on a fresh default-context state
$f = fopen(__FILE__, "r");   // creates default context (id 4)
t("scandir bad resource ctx", fn() => scandir(".", 0, $GLOBALS['f']));
t("opendir bad resource ctx", fn() => opendir(".", $GLOBALS['f']));
$fp = fopen(__FILE__, "r");
fclose($fp);
t("closedir on closed file", fn() => closedir($fp));
t("readdir on closed file", fn() => readdir($fp));
$c = stream_context_create();
t("closedir on context", fn() => closedir($c));
t("Directory::read on plain stream prop", function () {
    $o = dir(".");
    // cannot assign handle (readonly), so just check close/read errors
    return $o;
});
t("scandir int flags 2", fn() => scandir(".", 2)[0]);
