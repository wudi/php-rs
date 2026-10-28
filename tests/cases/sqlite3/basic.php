<?php
// SQLite3 core: open, exec, query, fetchArray modes, value mapping, errors
$f = sys_get_temp_dir() . '/php-rs-sqlite3-basic.db';
@unlink($f);

$db = new SQLite3($f);
var_dump($db->exec('CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT, score REAL, data BLOB, nul)'));
var_dump($db->exec("INSERT INTO t (name, score, data, nul) VALUES ('a', 1.5, x'00ff', NULL)"));
var_dump($db->lastInsertRowID());
var_dump($db->changes());
var_dump($db->exec("INSERT INTO t (name, score, data, nul) VALUES ('b', 2, 'txt', 42)"));

// fetch modes
foreach ([SQLITE3_ASSOC, SQLITE3_NUM, SQLITE3_BOTH] as $mode) {
    $r = $db->query('SELECT id, name, score, data, nul FROM t ORDER BY id');
    while (($row = $r->fetchArray($mode)) !== false) {
        var_dump($row);
    }
    var_dump($r->finalize());
}

// querySingle with and without a column
var_dump($db->querySingle('SELECT name FROM t WHERE id = 2'));
var_dump($db->querySingle('SELECT id, name FROM t WHERE id = 2', true));
var_dump($db->querySingle('SELECT * FROM t WHERE id = 99'));
var_dump($db->querySingle('SELECT * FROM t WHERE id = 99', true));

// failed statements
var_dump($db->exec('INSERT INTO nope VALUES (1)'));
var_dump($db->lastErrorMsg());
var_dump($db->lastErrorCode());
var_dump($db->lastExtendedErrorCode());
var_dump($db->query('SELECT * FROM nope'));

// escapeString is a static
var_dump(SQLite3::escapeString("it's a 'test'"));
var_dump($db->escapeString("x'y"));

// version shape
$v = SQLite3::version();
var_dump(array_keys($v));
var_dump(is_int($v['versionNumber']), is_string($v['versionString']));
var_dump($db->version() === $v);

var_dump($db->close());
@unlink($f);
echo "Done\n";
