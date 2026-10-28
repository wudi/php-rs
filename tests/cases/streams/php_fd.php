<?php
// php://fd ignores the fopen mode entirely (php_fopen_wrapper.c:375-394):
// the stdio ops are always there, so a read mode still writes
$f = fopen("php://fd/1", "rkkk");
fwrite($f, "hi!\n");
fclose($f);
// the fd syntax errors are wrapper log entries: one caption per call
fopen("php://fd", "w");
fopen("php://fd/", "w");
fopen("php://fd/1/", "w");
echo "Done\n";
