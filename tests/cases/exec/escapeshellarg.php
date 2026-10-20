<?php
var_dump(escapeshellarg("it's"));
var_dump(escapeshellarg("a b"));
var_dump(escapeshellarg(""));
var_dump(escapeshellarg("é"));
var_dump(bin2hex(escapeshellarg("\x80")));
var_dump(exec("echo " . escapeshellarg("a'b c")));
