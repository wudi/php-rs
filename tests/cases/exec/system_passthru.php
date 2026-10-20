<?php
$l = system("echo one; echo two", $c);
var_dump($l, $c);
$r = passthru("printf 'raw\nout\n'", $c2);
var_dump($r, $c2);
$l2 = system("nonexistentcmdxyz 2>/dev/null", $c3);
var_dump($l2, $c3);
