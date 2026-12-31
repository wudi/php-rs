#[test]
fn ids() {
    super::Case::new(
        "resource/ids.php",
        r#"<?php
// PHP's resource ids are monotonic: an internal stream open spends one even
// when the stream is closed before PHP sees it, so each probe reports the ids
// consumed between two fopen() calls (list.c:36).
function id() {
    $r = fopen(__FILE__, "r");
    preg_match('/#(\d+)/', (string)$r, $m);
    return (int)$m[1];
}
function probe($label, $fn) {
    $a = id();
    ob_start();
    try { $fn(); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
    ob_end_clean();
    $b = id();
    echo str_pad($label, 26), "ids=", $b - $a - 1, "\n";
}

probe("include", fn() => include __FILE__ . ".inc");
probe("include missing", fn() => @include __FILE__ . ".nope");
probe("file_get_contents", fn() => file_get_contents(__FILE__));
probe("file_get_contents dir", fn() => @file_get_contents(__DIR__));
probe("file", fn() => file(__FILE__));
probe("readfile", fn() => readfile(__FILE__, false));
probe("file_put_contents", fn() => file_put_contents("/dev/null", "x"));
probe("md5_file", fn() => md5_file(__FILE__));
probe("parse_ini_file", fn() => @parse_ini_file(__FILE__ . ".ini"));
probe("scandir", fn() => scandir(__DIR__));
probe("scandir missing", fn() => @scandir(__DIR__ . "/nope"));
probe("opendir", fn() => opendir(__DIR__));
probe("opendir missing", fn() => @opendir(__DIR__ . "/nope"));
probe("dir", fn() => dir(__DIR__));
probe("glob", fn() => glob(__FILE__));
probe("is_file", fn() => is_file(__FILE__));
probe("stat", fn() => stat(__FILE__));
probe("data url", fn() => file_get_contents("data://text/plain,hi"));
probe("php://memory", fn() => fopen("php://memory", "r"));
"#,
    )
    .with_script()
    .fixture(
        "resource/ids.php.inc",
        super::RESOURCE_IDS_PHP_INC.as_bytes(),
    )
    .fixture(
        "resource/ids.php.ini",
        include_bytes!("../../../../tests/cases/resource/ids.php.ini"),
    )
    .check(
        r#"include                   ids=1
include missing           ids=0
file_get_contents         ids=1
file_get_contents dir     ids=1
file                      ids=1
readfile                  ids=1
file_put_contents         ids=1
md5_file                  ids=1
parse_ini_file            ids=1
scandir                   ids=1
scandir missing           ids=0
opendir                   ids=1
opendir missing           ids=0
dir                       ids=1
glob                      ids=0
is_file                   ids=0
stat                      ids=0
data url                  ids=2
php://memory              ids=1
"#
        .as_bytes(),
        0,
    );
}
