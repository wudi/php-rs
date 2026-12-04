--TEST--
Ev refuses signal zero before enqueuing a signal event
--EXTENSIONS--
ev
--INI--
fatal_error_backtraces=0
--FILE--
<?php
Ev::feedSignalEvent(0);
echo "unexpectedly returned\n";
?>
--EXPECTF--

Fatal error: Ev::feedSignalEvent(): Invalid signal value in %s on line %d
