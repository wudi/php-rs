<?php
$directory = tempnam(sys_get_temp_dir(), 'finfo-magic-dir');
unlink($directory);
mkdir($directory);
mkdir("$directory/subdir");
try {
    file_put_contents("$directory/z", "0 string/b OTHER second\n");
    file_put_contents("$directory/a", "# comment\r\n0 string/b SAMPLE first\n");
    file_put_contents("$directory/subdir/ignored", "invalid rule\n");
    $detector = new finfo(FILEINFO_NONE, $directory);
    var_dump($detector->buffer("SAMPLE\0x"), $detector->buffer("OTHER\0x"));

    file_put_contents("$directory/a", "# ignore\0remainder\n0 string/b SAMPLE after-nul");
    $detector = new finfo(FILEINFO_NONE, $directory);
    var_dump($detector->buffer("SAMPLE\0x"));
} finally {
    unlink("$directory/a");
    unlink("$directory/z");
    unlink("$directory/subdir/ignored");
    rmdir("$directory/subdir");
    rmdir($directory);
}
