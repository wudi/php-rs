<?php
// popen() write mode: the child inherits stdout, only stdin is a pipe.
$h = popen("cat", "w");
var_dump(fwrite($h, "written\n"));
var_dump(fflush($h));
var_dump(pclose($h));

$h = popen("cat > /dev/null", "w");
var_dump(fwrite($h, "discarded\n"));
var_dump(pclose($h));
