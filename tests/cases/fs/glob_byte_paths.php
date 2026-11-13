<?php
$cwd = getcwd();
$directory = tempnam(sys_get_temp_dir(), 'glob');
unlink($directory);
mkdir($directory);
chdir($directory);
$files = ['a', 'b', 'c1', 'c2', '.hidden', 'a*b', 'left{brace', "raw-\xff", "raw-\xc3\xa9"];
// Some filesystems reject non-UTF-8 names.
$files = array_filter($files, static fn ($name) => @touch($name));
mkdir('folder');
symlink('folder', 'folder-link');
symlink('absent', 'dangling');

foreach ([
    ['{c?,a,b}', GLOB_BRACE],
    ['{a,,b}', GLOB_BRACE],
    ['{}', GLOB_BRACE | GLOB_NOCHECK],
    ['{b,{missing,a}}', GLOB_BRACE | GLOB_NOCHECK],
    ['a\\*b', 0],
    ['a\\*b', GLOB_NOESCAPE | GLOB_NOCHECK],
    ['left{brace', GLOB_BRACE],
    ['c[[:digit:]]', 0],
    ['[[:alnum:]]x', 0],
    ['c[^2]', 0],
    ['raw-?', 0],
    ['raw-??', 0],
    ['.*', 0],
    ['folder*', GLOB_MARK],
    ['dangling', 0],
    ['folder*//', 0],
] as [$pattern, $flags]) {
    echo $pattern, ': ', implode(' ', array_map('bin2hex', glob($pattern, $flags))), "\n";
}

unlink('dangling');
unlink('folder-link');
rmdir('folder');
foreach ($files as $name) {
    unlink($name);
}
chdir($cwd);
rmdir($directory);
