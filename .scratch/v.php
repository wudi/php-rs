<?php
function t($label, $fn) {
    echo "--- $label\n";
    try { var_dump($fn()); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
}
t("opendir empty", fn() => opendir(""));
t("dir empty", fn() => dir(""));
t("scandir empty", fn() => scandir(""));
t("opendir bad ctx", fn() => opendir(".", new stdClass));
t("dir bad ctx", fn() => dir(".", 5));
t("scandir bad ctx", fn() => scandir(".", 0, new stdClass));
t("scandir ctx only", fn() => scandir(".", 0, null));
t("scandir sort 2", fn() => scandir(".", 2));
t("scandir sort 3", fn() => scandir(".", 3));
$d = opendir(".");
$d->close ?? null;
t("Directory::read closed", function () use ($d) {
    closedir($d);
    return readdir($d);
});
t("Directory obj after close", function () {
    $o = dir(".");
    $o->close();
    try { return $o->read(); } catch (Throwable $e) { return get_class($e) . ": " . $e->getMessage(); }
});
t("Directory obj rewind after close", function () {
    $o = dir(".");
    $o->close();
    try { return $o->rewind(); } catch (Throwable $e) { return get_class($e) . ": " . $e->getMessage(); }
});
t("Directory obj close twice", function () {
    $o = dir(".");
    $o->close();
    try { return $o->close(); } catch (Throwable $e) { return get_class($e) . ": " . $e->getMessage(); }
});
t("Directory handle altered", function () {
    $o = dir(".");
    $o->handle = 42;
    try { return $o->read(); } catch (Throwable $e) { return get_class($e) . ": " . $e->getMessage(); }
});
t("readdir null after closed default", function () {
    $o = opendir(".");
    closedir($o);
    return readdir();
});
