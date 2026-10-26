<?php
// Resource ids are monotonic and every internal stream open spends one, so
// dir() must report the id a fresh fopen gets minus the opens between them.
$d = dir(__DIR__);
echo $d->handle, "\n";
echo $d->read(), "\n";
echo $d->read(), "\n";
$d->rewind();
echo $d->read(), "\n";
$f = fopen(__FILE__, "r");
echo $f, "\n";
$d->close();
echo $d->handle, "\n";
try { $d->read(); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { $d->rewind(); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { $d->close(); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
echo fopen(__FILE__, "r"), "\n";
