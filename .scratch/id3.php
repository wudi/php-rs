<?php
stream_context_get_default();
function id() { $r = fopen(__FILE__, "r"); preg_match('/#(\d+)/', (string)$r, $m); return (int)$m[1]; }
function probe($label, $fn) {
    $a = id();
    ob_start(); try { $fn(); } catch (Throwable $e) {} ob_end_clean();
    $b = id();
    echo str_pad($label, 32), "ids=", $b - $a - 1, "\n";
}
$inc = __DIR__ . "/inc1.php";
file_put_contents($inc, "<?php \$q = 1;");
probe("include existing", fn() => include $inc);
probe("include existing again", fn() => include $inc);
probe("include_once already", fn() => include_once $inc);
probe("require_once already", fn() => require_once $inc);
probe("include missing", fn() => @include __DIR__ . "/nope.php");
probe("spl_autoload", fn() => spl_autoload_register(function ($c) {}));
probe("parse_ini_file", fn() => parse_ini_file(__FILE__));
probe("parse_ini_string", fn() => parse_ini_string("a=1"));
probe("file_get_contents ok", fn() => file_get_contents(__FILE__));
probe("file_get_contents missing", fn() => @file_get_contents(__DIR__ . "/nope"));
probe("fgc data://", fn() => file_get_contents("data://text/plain,hi"));
probe("fgc data:// base64", fn() => file_get_contents("data://text/plain;base64,aGk="));
probe("fgc php://temp", fn() => file_get_contents("php://temp"));
probe("fgc php://memory", fn() => file_get_contents("php://memory"));
probe("readfile php://temp", fn() => readfile("php://temp"));
probe("fpc php://memory", fn() => file_put_contents("php://memory", "x"));
probe("fopen data://", fn() => fopen("data://text/plain,hi", "r"));
probe("fopen php://memory", fn() => fopen("php://memory", "r+"));
unlink($inc);
