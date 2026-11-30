<?php
// ftok(): pathname + one-byte project id → System V IPC key (ext/standard/ftok.c).

function show($label, $fn) {
    echo "== $label ==\n";
    try {
        var_dump($fn());
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}

$here = __FILE__;
show("file", fn() => ftok($here, "p"));
show("again", fn() => ftok($here, "p"));
show("other-id", fn() => ftok($here, "q"));
show("nul-id", fn() => ftok($here, "\0"));
show("high-id", fn() => ftok($here, "\xFF"));
show("dir", fn() => ftok(__DIR__, "p"));

show("empty", fn() => ftok("", "a"));
show("proj-empty", fn() => ftok($here, ""));
show("proj-long", fn() => ftok($here, "ab"));
show("proj-utf8", fn() => ftok($here, "é"));
show("path-nul", fn() => ftok("a\0b", "a"));
show("both-bad", fn() => ftok("a\0b", []));
show("empty-proj", fn() => ftok("", "ab"));
show("missing", fn() => ftok("/no/such/ftok-path-xyz", "q"));
show("int-proj", fn() => ftok($here, 65));
show("null-file", fn() => ftok(null, "a"));
show("arr-file", fn() => ftok([], "a"));
show("too-few", fn() => ftok($here));
show("too-many", fn() => ftok($here, "a", "b"));
show("named", fn() => ftok(project_id: "p", filename: $here));
show("strict", fn() => eval('declare(strict_types=1); return ftok(".", 65);'));

// Relative names stay in the warning text; both interpreters share this tree.
$base = "php_rs_ftok_case";
@mkdir("$base/ok", 0777, true);
file_put_contents("$base/ok/f", "x");
chdir("$base/ok");
ini_set("open_basedir", ".");
show("basedir-in", fn() => ftok("f", "a"));
show("basedir-out", fn() => ftok("..", "a"));
show("basedir-missing", fn() => ftok("nope", "a"));
