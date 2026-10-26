<?php
foreach ([["opendir", "."], ["dir", "."], ["scandir", "."]] as [$f, $p]) {
    try { var_dump($f($p, 5)); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
    try { var_dump($f($p, new stdClass)); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
}
$c = stream_context_create();
var_dump(opendir(".", $c));
var_dump(scandir(".", 0, $c));
