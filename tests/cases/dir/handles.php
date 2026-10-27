<?php
// dir.c: null handle, non-directory handle, empty path, and the last-opened
// default directory stream.
$f = fopen(__FILE__, "r");

function t($label, $fn) {
    echo $label, ": ";
    try { var_dump($fn()); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
}

t("readdir file", fn() => readdir($f));
t("rewinddir file", fn() => rewinddir($f));
t("closedir file", fn() => closedir($f));
t("readdir int", fn() => readdir(1));
t("readdir null (no dir)", fn() => readdir(null));
t("scandir empty", fn() => scandir(""));
t("opendir empty", fn() => opendir(""));
t("dir empty", fn() => dir(""));
t("scandir missing", fn() => scandir(__DIR__ . "/nope"));
t("opendir missing", fn() => opendir(__DIR__ . "/nope"));
t("dir missing", fn() => dir(__DIR__ . "/nope"));
t("opendir file", fn() => opendir(__FILE__));

$d = opendir(__DIR__);
t("readdir null (dir)", fn() => readdir(null));
t("readdir null again", fn() => readdir(null));
t("rewinddir null", fn() => rewinddir(null));
t("readdir null after rewind", fn() => readdir(null));
t("closedir null", fn() => closedir(null));
t("readdir null after close", fn() => readdir(null));
t("readdir closed", fn() => readdir($d));
fclose($f);
