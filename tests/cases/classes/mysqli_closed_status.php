<?php
// A failed constructor leaves MYSQLI_RESOURCE unset in Zend, so both
// close() and query() report "already closed", not "not fully initialized".
mysqli_report(MYSQLI_REPORT_OFF);
$c = @new mysqli('!!! invalid host !!!', 'root', '', 'test', 1);
foreach (['close', 'query'] as $m) {
    try {
        $m === 'query' ? $c->query('SELECT 1') : $c->close();
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
}
