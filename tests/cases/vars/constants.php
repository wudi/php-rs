<?php
define("APP_NAME", "php-rs");
define("LIMIT", 42);
echo APP_NAME, "|", constant("LIMIT"), "|", defined("APP_NAME") ? "y" : "n", "|", defined("NOPE") ? "y" : "n", "\n";
echo time() > 1700000000 ? "t" : "f", "\n";
echo gettype(microtime(true)), "\n";
