<?php
// SQLite3 error handling: warnings vs exceptions, closed objects, bad opens
$f = sys_get_temp_dir() . '/php-rs-sqlite3-errors.db';
@unlink($f);

$db = new SQLite3($f);
$db->exec('CREATE TABLE t (a INTEGER PRIMARY KEY)');
var_dump($db->exec('INSERT INTO t VALUES (1)'));
// constraint violation as a warning, then as an exception
var_dump($db->exec('INSERT INTO t VALUES (1)'));
var_dump($db->lastErrorMsg());
var_dump($db->lastErrorCode());
var_dump($db->lastExtendedErrorCode());

$db->enableExceptions(true);
try {
    $db->exec('INSERT INTO t VALUES (1)');
} catch (SQLite3Exception $e) {
    echo get_class($e), ': ', $e->getMessage(), ' [', $e->getCode(), "]\n";
}
var_dump($db->querySingle('SELECT count(*) FROM t'));
try {
    $db->exec('This is not SQL');
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}

// statements and results are unusable once the db is gone
$stmt = $db->prepare('SELECT 1');
$res = $db->query('SELECT 1');
var_dump($db->close());
foreach ([[$stmt, 'execute'], [$stmt, 'getSQL'], [$res, 'fetchArray'], [$res, 'numColumns']] as [$o, $m]) {
    try {
        var_dump($o->$m());
    } catch (Throwable $e) {
        echo get_class($e), ': ', $e->getMessage(), "\n";
    }
}
try {
    var_dump($db->query('SELECT 1'));
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
try {
    var_dump($db->close());
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
var_dump($db->lastErrorMsg());
var_dump($db->lastInsertRowID());

// opening a file inside a missing directory fails
$bad = new SQLite3(sys_get_temp_dir() . '/php-rs-sqlite3-missing-dir/x.db');
var_dump($bad->close());
@unlink($f);
echo "Done\n";
