<?php
// phpinfo(INFO_VARIABLES) / INFO_ENVIRONMENT / INFO_ALL (main/php_ini.c,
// ext/standard/info.c): a "Variable => Value" table, the superglobals dumped
// one row per element, nested arrays through print_r(), and the
// $GLOBALS-vs-symbol-table split that bug80915 and bug81048 pin.

$_ENV = [];
$_SERVER = [
    'plain' => 'text',
    'num' => 42,
    'float' => 1.5,
    'true' => true,
    'false' => false,
    'null' => null,
    'arr' => ['a' => 1, 'b' => ['c' => 'd']],
];
$_GET = ['q' => 'x&y'];

ob_start();
phpinfo(INFO_VARIABLES);
$v = ob_get_clean();
var_dump(str_starts_with($v, "phpinfo()\n\nPHP Variables\n\nVariable => Value\n"));
var_dump(str_contains($v, "\$_SERVER['plain'] => text\n"));
var_dump(str_contains($v, "\$_SERVER['num'] => 42\n"));
var_dump(str_contains($v, "\$_SERVER['float'] => 1.5\n"));
var_dump(str_contains($v, "\$_SERVER['true'] => 1\n"));
var_dump(str_contains($v, "\$_SERVER['false'] => \n"));
var_dump(str_contains($v, "\$_SERVER['null'] => \n"));
var_dump(str_contains($v, "\$_GET['q'] => x&y\n"));
// nested arrays go through print_r(), including its trailing newline
var_dump(str_contains($v, "\$_SERVER['arr'] => Array\n(\n    [a] => 1\n"));
// an assigned $_ENV is not replaced by the environment
var_dump(!str_contains($v, "\$_ENV["));

// a reference to $_SERVER still dumps (bug80915)
$_SERVER = ['test' => 'test'];
$reference =& $_SERVER;
ob_start();
phpinfo(INFO_VARIABLES);
$v2 = ob_get_clean();
var_dump(str_contains($v2, "\$_SERVER['test'] => test\n"));

// Environment lists the process environment, one row per entry
ob_start();
phpinfo(INFO_ENVIRONMENT);
$e = ob_get_clean();
var_dump(str_starts_with($e, "phpinfo()\n\nEnvironment\n\nVariable => Value\n"));
var_dump(str_contains($e, "\nPATH => "));

// INFO_ALL is the whole thing: every section header in order
ob_start();
phpinfo();
$a = ob_get_clean();
var_dump(str_contains($a, "\n\nPHP Credits\n"));
var_dump(preg_match('/^(?:PHP|php-rs) License$/m', $a) === 1);
var_dump(str_contains($a, "\n\nEnvironment\n\nVariable => Value\n"));
var_dump(substr_count($a, "\n\nPHP Variables\n\nVariable => Value\n"));
