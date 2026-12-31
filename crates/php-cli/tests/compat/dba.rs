#[test]
fn database() {
    super::Case::new("dba/database.php", r#"<?php
// requires: dba

$path = tempnam(sys_get_temp_dir(), 'dba-');
try {
    $db = dba_open($path, 'n', 'flatfile');
    var_dump($db instanceof Dba\Connection);
    var_dump(dba_insert(['build', 'version'], "8.5\0dev", $db));
    var_dump(dba_insert('[build]version', 'duplicate', $db));
    var_dump(dba_replace('status', 'ready', $db));
    var_dump(dba_fetch(['build', 'version'], $db), dba_exists('missing', $db));
    var_dump(dba_firstkey($db), dba_nextkey($db), dba_nextkey($db));
    var_dump(dba_sync($db));
    dba_close($db);
    try {
        dba_fetch('status', $db);
    } catch (Error $error) {
        echo $error->getMessage(), "\n";
    }
    $db = dba_open($path, 'r', 'flatfile');
    var_dump(dba_fetch('status', $db), in_array(realpath($path), dba_list(), true));
    dba_close($db);
} finally {
    unlink($path);
}
"#)
        .check(b"bool(true)\nbool(true)\nbool(false)\nbool(true)\nstring(7) \"8.5\0dev\"\nbool(false)\nstring(14) \"[build]version\"\nstring(6) \"status\"\nbool(false)\nbool(true)\nDBA connection has already been closed\nstring(5) \"ready\"\nbool(true)\n", 0);
}
