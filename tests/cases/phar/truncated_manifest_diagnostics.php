<?php
// requires: phar

$directory = realpath(sys_get_temp_dir()) . '/php-rs-phar-' . bin2hex(random_bytes(8));
mkdir($directory);
try {
    foreach (['', '1', '12', '123', ' ?>', " ?>\r", " ?>\n"] as $i => $suffix) {
        $path = "$directory/archive-$i.phar";
        $source = '<?php __HALT_COMPILER();' . $suffix;
        file_put_contents($path, $source);
        try {
            new Phar($path);
        } catch (UnexpectedValueException $error) {
            echo str_replace($path, '<archive>', $error->getMessage()), "\n";
        } finally {
            var_dump(file_get_contents($path) === $source);
            unlink($path);
        }
    }
} finally {
    rmdir($directory);
}
