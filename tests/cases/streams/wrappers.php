<?php
// php://memory, php://temp, php://output, php://fd, data://, file://

// php://memory round trip with seek
$m = fopen('php://memory', 'w+');
fwrite($m, "hello world");
var_dump(ftell($m));
fseek($m, 0);
var_dump(fread($m, 5), ftell($m));
fseek($m, 0, SEEK_END);
var_dump(ftell($m));
var_dump(fread($m, 20));
fseek($m, 6);
var_dump(fgets($m));
fclose($m);

// truncate semantics
$m = fopen('php://memory', 'w+');
fwrite($m, "0123456789");
var_dump(ftruncate($m, 4));
fseek($m, 0);
var_dump(stream_get_contents($m));
var_dump(ftruncate($m, 12));
fseek($m, 0);
var_dump(bin2hex(stream_get_contents($m)));
fclose($m);

// php://temp under the spill threshold
$t = fopen('php://temp', 'w+');
fwrite($t, str_repeat('a', 100));
fseek($t, 0);
var_dump(strlen(stream_get_contents($t)));
var_dump(fclose($t));

// php://temp with an explicit tiny maxmemory also stays in memory
$t = fopen('php://temp/maxmemory:64', 'w+');
fwrite($t, "short");
fseek($t, 0);
var_dump(stream_get_contents($t));
fclose($t);

// php://output goes to the output buffer
$o = fopen('php://output', 'w');
fwrite($o, "via-output\n");
fclose($o);

// php://stdout / php://stderr write
$so = fopen('php://stdout', 'w');
fwrite($so, "via-stdout\n");
fclose($so);

// php://stdin is not writable here (but opens fine)
$si = fopen('php://stdin', 'r');
var_dump(is_resource($si));
fclose($si);

// data:// base64 and plain
$d = fopen('data://text/plain;base64,aGVsbG8=', 'r');
var_dump(stream_get_contents($d));
fclose($d);
$d = fopen('data://text/plain,hi%20there+you', 'r');
var_dump(stream_get_contents($d));
fclose($d);

// file:// absolute path
$f = fopen('file://' . __FILE__, 'r');
var_dump(is_resource($f));
fclose($f);

// file:// relative path is rejected
var_dump(fopen('file://relative.php', 'r'));

// unknown wrapper warning
var_dump(fopen("bad://foo", "r"));

// bad php:// url
var_dump(fopen("php://nosuchthing", "r"));

// php://fd dup of stdout
$fd = fopen('php://fd/' . (int)STDOUT, 'w');
var_dump(is_resource($fd));
fclose($fd);

// fopen mode errors on real files
var_dump(@fopen(__FILE__, 'z'));

// writing and re-reading a php://memory stream opened "r+" then rewound
$m = fopen('php://memory', 'r+');
fwrite($m, "abc");
rewind($m);
var_dump(stream_get_contents($m));
fclose($m);

// stream_resolve_include_path: include_path entries, then the script's own
// directory; a protocol never resolves through realpath (fopen_wrappers.c).
$d = sys_get_temp_dir() . '/php-rs-rip';
@mkdir($d);
@mkdir("$d/nested");
file_put_contents("$d/file", 'x');
file_put_contents("$d/nested/file", 'y');
set_include_path("$d:$d/nested");
var_dump(str_replace($d, 'D', (string) stream_resolve_include_path('file')));
var_dump(str_replace($d, 'D', (string) stream_resolve_include_path('nested/file')));
var_dump(stream_resolve_include_path('missing'));
set_include_path("$d/nested:$d");
var_dump(str_replace($d, 'D', (string) stream_resolve_include_path('file')));
var_dump(str_replace($d, 'D', (string) stream_resolve_include_path("file://$d/file")));
var_dump(stream_resolve_include_path('php://stdin'));
var_dump(stream_resolve_include_path(''));
unlink("$d/file");
unlink("$d/nested/file");
rmdir("$d/nested");
rmdir($d);

// glob:// lists the basenames its pattern matched (glob_wrapper.c:122)
$g = sys_get_temp_dir() . '/php-rs-glob';
@mkdir($g);
touch("$g/a.txt");
touch("$g/b.php");
$cwd = getcwd();
chdir($g);
var_dump(scandir('glob://*'));
var_dump(scandir('glob://*.php'));
var_dump(scandir('glob://nomatch*'));
chdir($cwd);
var_dump(scandir('glob://' . $g . '/*.txt'));
unlink("$g/a.txt");
unlink("$g/b.php");
rmdir($g);
