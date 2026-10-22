<?php
// the included file is reported by its realpath: the "./" is removed
try {
    include __DIR__ . "/inc_sub/./helper.inc";
} catch (Exception $e) {
    echo $e->getFile(), ":", $e->getLine(), "\n";
}
