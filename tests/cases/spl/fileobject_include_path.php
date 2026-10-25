<?php
// SplFileObject's third constructor argument resolves the path through
// include_path and reports the resolved path as the object's path.
$d = sys_get_temp_dir() . '/spl_inc_' . getmypid();
@mkdir($d . '/sub', 0777, true);
file_put_contents($d . '/sub/target.txt', "line\n");
chdir($d);
set_include_path('sub');
$f = new SplFileObject('target.txt', 'r', true);
var_dump(basename($f->getPath()), $f->getFilename(), basename(dirname($f->getPathname())));
var_dump($f->fgets());
try {
    new SplFileObject('missing.txt', 'r', true);
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
unlink($d . '/sub/target.txt');
rmdir($d . '/sub');
rmdir($d);
