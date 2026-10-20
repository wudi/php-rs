<?php
var_dump(bin2hex(escapeshellcmd("a;b`c")));
var_dump(bin2hex(escapeshellcmd('a"b"c"d')));
var_dump(bin2hex(escapeshellcmd("''''")));
var_dump(bin2hex(escapeshellcmd('"""')));
var_dump(bin2hex(escapeshellcmd("x'y\"z")));
var_dump(bin2hex(escapeshellcmd("\xC3")));
var_dump(bin2hex(escapeshellcmd("a\\$b c*d")));
