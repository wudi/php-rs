<?php
foreach (["md5_file", "sha1_file"] as $f) {
    echo "--- $f\n";
    var_dump(@$f(__DIR__));
    var_dump(@$f(__DIR__ . "/nope"));
    var_dump(@$f(""));
    var_dump(@$f("zzz://x"));
    var_dump(@$f("data://text/plain,hi"));
    var_dump(@$f("php://memory"));
}
