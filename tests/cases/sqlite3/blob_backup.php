<?php
// openBlob streams and SQLite3::backup
$db = new SQLite3(':memory:');
$db->exec('CREATE TABLE t (b BLOB)');
$db->exec("INSERT INTO t VALUES (x'00010203040506070809')");

$blob = $db->openBlob('t', 'b', 1);
var_dump(get_resource_type($blob));
var_dump(stream_get_meta_data($blob)['stream_type']);
var_dump(bin2hex(fread($blob, 4)));
var_dump(ftell($blob));
var_dump(bin2hex(stream_get_contents($blob)));
var_dump(feof($blob));
var_dump(fseek($blob, 0, SEEK_SET));
var_dump(bin2hex(fread($blob, 2)));
var_dump(fclose($blob));

$rw = $db->openBlob('t', 'b', 1, 'main', SQLITE3_OPEN_READWRITE);
var_dump(fwrite($rw, 'AB'));
var_dump(fseek($rw, 2, SEEK_SET));
var_dump(fwrite($rw, 'Z'));
fclose($rw);
var_dump(bin2hex($db->querySingle('SELECT b FROM t', false)));

// backup between two in-memory databases
$src = new SQLite3(':memory:');
$src->exec('CREATE TABLE s (v)');
$src->exec('INSERT INTO s VALUES (42)');
$dst = new SQLite3(':memory:');
var_dump($src->backup($dst));
var_dump($dst->querySingle('SELECT v FROM s'));

// a locked source cannot be backed up
$dst2 = new SQLite3(':memory:');
var_dump($src->exec('BEGIN EXCLUSIVE'));
var_dump($src->backup($dst2));
$src->exec('ROLLBACK');

// extended result codes and busy timeout
var_dump($src->enableExtendedResultCodes());
var_dump($src->busyTimeout(250));

// loading extensions is disabled without a configured directory
var_dump($src->loadExtension('nope'));
try {
    $src->loadExtension('');
} catch (ValueError $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
echo "Done\n";
