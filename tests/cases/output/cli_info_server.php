<?php
// `php -i` prints $_SERVER before the CLI rewrites php_self, script_filename,
// or request argc (sapi/cli/php_cli.c). The four script names stay empty and
// argv is not registered yet.
$cmd = escapeshellarg(PHP_BINARY) . ' -n -i';
$out = shell_exec($cmd);
$keys = ["PHP_SELF", "SCRIPT_NAME", "SCRIPT_FILENAME", "PATH_TRANSLATED", "argc", "argv"];
foreach (preg_split("/\r\n|\n|\r/", (string) $out) as $line) {
    foreach ($keys as $key) {
        if (str_starts_with($line, '$_SERVER[\'' . $key . '\']')) {
            echo $line, "\n";
        }
    }
}
