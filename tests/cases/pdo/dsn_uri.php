<?php
// requires: pdo_sqlite
// a `uri:` DSN is opened through PHP's streams (so `file://` works) and only
// the first line is used (pdo_dbh.c:dsn_from_uri / php_stream_get_line)
$f = tempnam(sys_get_temp_dir(), 'pdo-uri');
file_put_contents($f, 'sqlite:' . sys_get_temp_dir() . '/pdo-uri-db.sqlite');
$db = new PDO('uri:file://' . $f);
echo get_class($db), "\n";

// an empty file reads as no DSN at all
file_put_contents($f, '');
try {
    new PDO('uri:file://' . $f);
} catch (PDOException $e) {
    echo $e->getMessage(), "\n";
}
unlink($f);
@unlink(sys_get_temp_dir() . '/pdo-uri-db.sqlite');
