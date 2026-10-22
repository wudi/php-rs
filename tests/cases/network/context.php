<?php
// stream_context_* (ext/standard/streamsfuncs.c): options[wrapper][name] plus
// the params table, and the default context FG(default_context).
$c = stream_context_create();
var_dump(get_resource_type($c), get_debug_type($c));
var_dump(stream_context_get_options($c));
var_dump(stream_context_get_params($c));

$c = stream_context_create(["http" => ["method" => "POST"], "ssl" => ["verify_peer" => false]]);
var_dump(stream_context_get_options($c));

var_dump(stream_context_set_option($c, "http", "header", "X: 1"));
var_dump(stream_context_set_option($c, ["ssl" => ["verify_peer_name" => false]]));
var_dump(stream_context_set_options($c, ["ftp" => ["a" => 1]]));
var_dump(stream_context_get_options($c));

// a packed inner array is skipped, not an error
var_dump(stream_context_set_options($c, ["packed" => [1, 2]]));
var_dump(stream_context_get_options($c)["packed"] ?? "absent");

// integer keys have no wrapper name, so the wrapper is skipped
stream_context_set_options($c, ["int" => [5 => "x", "y" => 3]]);
var_dump(stream_context_get_options($c)["int"]);

foreach ([["a"], ["a" => 1], [1 => ["b" => 1]]] as $bad) {
    try {
        stream_context_create($bad);
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}

foreach ([5, "nope", [], [1, 2, 3], ["stdClass", "m"]] as $bad) {
    try {
        stream_context_create(null, ["notification" => $bad]);
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}

try {
    stream_context_create(null, ["options" => 5]);
} catch (Throwable $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
$p = stream_context_create(null, ["options" => ["http" => ["a" => 1]]]);
var_dump(stream_context_get_options($p));

$f = function () {};
$q = stream_context_create(null, ["notification" => $f]);
var_dump(array_keys(stream_context_get_params($q)));
var_dump(stream_context_set_params($q, ["notification" => "strlen"]));
var_dump(array_keys(stream_context_get_params($q)));

// the default context is a singleton and is what the transports inherit
var_dump(stream_context_get_default() === stream_context_get_default());
stream_context_set_default(["http" => ["method" => "PUT"]]);
var_dump(stream_context_get_options(stream_context_get_default()));
var_dump(stream_context_get_options(stream_context_get_default(["a" => ["b" => 2]])));

try {
    stream_context_get_options(1);
} catch (Throwable $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
try {
    stream_context_set_option($q, "a", null, 1);
} catch (Throwable $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
try {
    stream_context_set_option($q, "a", "b");
} catch (Throwable $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
try {
    stream_context_set_option($q, ["a" => ["b" => 1]], "x", 1);
} catch (Throwable $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
