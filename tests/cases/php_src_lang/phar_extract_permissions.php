<?php
$dir = tempnam(sys_get_temp_dir(), 'phar-mode-');
unlink($dir);
mkdir($dir);
$archive = new PharData($dir . '/archive.tar');
foreach (['executable' => 0755, 'private' => 0600] as $name => $mode) {
    $archive[$name] = $name;
    $archive[$name]->chmod($mode);
}
$archive->extractTo($dir . '/out');
foreach (['executable', 'private'] as $name) {
    $path = $dir . '/out/' . $name;
    printf("%o %s\n", fileperms($path) & 0777, file_get_contents($path));
    unlink($path);
}
rmdir($dir . '/out');
unset($archive);
unlink($dir . '/archive.tar');
rmdir($dir);
