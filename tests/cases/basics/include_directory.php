<?php
// include of a directory: resolve like php_resolve_path (realpath of dirs
// too), then STREAM_OPEN_FOR_INCLUDE rejects !S_ISREG. The first warning
// quotes the resolved path and the strerror open/isatty left behind.

$d = __DIR__ . '/include_directory_tmp';
@mkdir($d);

include $d;

$old = getcwd();
chdir(sys_get_temp_dir());
ini_set('include_path', dirname($d));
include 'include_directory_tmp';

include '/dev/null';

chdir($old);
@rmdir($d);
echo "Done\n";
