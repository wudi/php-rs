<?php
// proc_close closes the child's pipe ends before waiting, so /bin/cat sees
// EOF and proc_open.c:288's "Close all handles to avoid a deadlock" holds;
// the $pipes streams become Unknown resources (proc_open.c:291).
$ds = array(0 => array("pipe","r"), 1 => array("pipe","w"));
$cat = proc_open("/bin/cat", $ds, $pipes);
var_dump(fwrite($pipes[0], "hi\n"));
var_dump(fread($pipes[1], 3));
var_dump(proc_close($cat));
var_dump($pipes[0], $pipes[1]);
try {
    fwrite($pipes[0], "x");
} catch (TypeError $e) {
    echo "TypeError\n";
}
