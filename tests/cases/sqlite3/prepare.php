<?php
// SQLite3Stmt: prepare, bindValue/bindParam, types, execute, metadata
$db = new SQLite3(':memory:');
$db->exec('CREATE TABLE t (id INTEGER, txt TEXT, num REAL, bin BLOB, nothing)');

$stmt = $db->prepare('INSERT INTO t VALUES (:id, :txt, :num, :bin, :nothing)');
var_dump($stmt->getSQL());
var_dump($stmt->bindValue(':id', 7, SQLITE3_INTEGER));
var_dump($stmt->bindValue('txt', 'hi', SQLITE3_TEXT));
var_dump($stmt->bindValue(':num', 1.25, SQLITE3_FLOAT));
var_dump($stmt->bindValue(':bin', "\x01\x02\x00", SQLITE3_BLOB));
var_dump($stmt->bindValue(':nothing', null, SQLITE3_NULL));
$res = $stmt->execute();
var_dump($res);
var_dump($res->finalize());

// bindParam writes integer back in place
$count = 3;
$sel = $db->prepare('SELECT ? + 1');
$sel->bindParam(1, $count, SQLITE3_INTEGER);
$r = $sel->execute();
var_dump($r->fetchArray(SQLITE3_NUM));
$r->finalize();
$count = 10;
var_dump($sel->execute()->fetchArray(SQLITE3_NUM));

// column metadata
$q = $db->query('SELECT id, txt, num, bin, nothing FROM t');
var_dump($q->numColumns());
var_dump($q->columnName(0), $q->columnName(1), $q->columnName(4));
var_dump($q->columnType(SQLITE3_INTEGER), $q->columnType(SQLITE3_TEXT), $q->columnType(SQLITE3_NULL));
$q->finalize();

// unbound and rebound parameters
$p = $db->prepare('SELECT ?');
var_dump($p->execute()->fetchArray(SQLITE3_NUM));
$p->bindValue(1, 'bound', SQLITE3_TEXT);
var_dump($p->execute()->fetchArray(SQLITE3_NUM));
var_dump($p->clear());
var_dump($p->execute()->fetchArray(SQLITE3_NUM));

// reset returns to the start of the result set
$p->bindValue(1, 5, SQLITE3_INTEGER);
$e = $p->execute();
var_dump($e->reset());
$e->finalize();

// blob from a stream
$s = fopen('php://memory', 'w+');
fwrite($s, 'stream-bytes');
$b = $db->prepare('INSERT INTO t (bin) VALUES (?)');
$b->bindValue(1, $s, SQLITE3_BLOB);
$b->execute();
fclose($s);
$r = $db->query('SELECT bin, typeof(bin) FROM t WHERE rowid = 2');
var_dump($r->fetchArray(SQLITE3_NUM));
$r->finalize();

// statement after close
var_dump($db->close());
var_dump($stmt->execute());
var_dump($stmt->getSQL());
echo "Done\n";
