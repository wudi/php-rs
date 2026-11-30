<?php
// requires: phar

$folder = sys_get_temp_dir() . '/phar-intercept-' . bin2hex(random_bytes(8));
mkdir($folder);
$originalDirectory = getcwd();
chdir($folder);
$archivePath = "$folder/archive.tar";
file_put_contents('outside.txt', "host fallback\n");

try {
    $archive = new PharData($archivePath);
    $archive['shared.txt'] = "archive root\n";
    $archive['docs/shared.txt'] = "archive nested\n";
    $archive['docs/list/a.txt'] = 'a';
    $archive['extras/include.txt'] = "include path\n";
    $archive['docs/run.php'] = <<<'PHP'
<?php
Phar::interceptFileFuncs();
echo file_get_contents('shared.txt');
echo file_get_contents('./shared.txt');
echo file_get_contents('shared.txt', true);
set_include_path('phar://' . $archivePath . '/extras');
echo file_get_contents('include.txt', true);
$stream = fopen('include.txt', 'rb', true);
echo fgets($stream);
fclose($stream);
var_dump(readfile('include.txt', true));
echo file_get_contents('outside.txt');
$stream = fopen('./shared.txt', 'rb');
echo fgets($stream);
fclose($stream);
var_dump(readfile('shared.txt'));
$directory = opendir('./list');
var_dump(readdir($directory), readdir($directory));
closedir($directory);
var_dump(filesize('./shared.txt'), lstat('shared.txt')['size'], filetype('./list'));
var_dump(file_exists('outside.txt'), is_file('./shared.txt'), is_dir('./list'));
PHP;
    include 'phar://' . $archivePath . '/docs/run.php';
    var_dump(file_exists('outside.txt'));
} finally {
    chdir($originalDirectory);
    unset($archive);
    unlink("$folder/outside.txt");
    if (is_file($archivePath)) {
        unlink($archivePath);
    }
    rmdir($folder);
}
