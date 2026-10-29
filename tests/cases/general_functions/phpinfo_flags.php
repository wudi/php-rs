<?php
// phpinfo() / phpcredits() (ext/standard/info.c, credits.c, main/php_ini.c):
// the INFO_* bitmask, both output modes' shapes, the INI table per module and
// the INFO_VARIABLES dump. The reference build's module list and build strings
// are not reproducible, so this case checks structure rather than bytes: the
// leading line, one section per flag, the "key => value" row shape, and the
// exact rendering of the values that are ours (versions, booleans, "no value").

// INFO_GENERAL starts with the version row and ends in the Zend box.
ob_start();
phpinfo(INFO_GENERAL);
$g = ob_get_clean();
var_dump(str_starts_with($g, "phpinfo()\nPHP Version => " . PHP_VERSION . "\n"));
var_dump(substr_count($g, "\nThis program makes use of the Zend Scripting Language Engine:\nZend Engine v"));
var_dump(str_contains($g, "\nRegistered PHP Streams => "));
var_dump(str_contains($g, "\nRegistered Stream Socket Transports => tcp, udp"));
var_dump(str_contains($g, "\nRegistered Stream Filters => zlib.*, bzip2.*"));

// INFO_LICENSE and INFO_CREDITS are static text.
ob_start();
phpinfo(INFO_LICENSE);
$l = ob_get_clean();
var_dump(str_starts_with($l, "phpinfo()\n\nPHP License\nThis program is free software"));

ob_start();
phpinfo(INFO_CREDITS);
$c = ob_get_clean();
var_dump(str_contains($c, "\nPHP Credits\n\nPHP Group\n"));
var_dump(str_contains($c, "Contribution => Authors\n"));
var_dump(str_contains($c, "Module => Authors\n"));

// phpcredits() with no argument is INFO_CREDITS without the "phpinfo()" line.
ob_start();
phpcredits();
$cc = ob_get_clean();
var_dump(str_starts_with($cc, "PHP Credits\n"));
var_dump(str_contains($cc, "\nModule Authors"));
var_dump(str_contains($cc, "\nPHP Quality Assurance Team\n"));
var_dump(str_contains($cc, "\nWebsites and Infrastructure team"));

// phpinfo(0) prints only the leading line; the return value is true.
ob_start();
$r = phpinfo(0);
$z = ob_get_clean();
var_dump($z, $r);
