<?php
// requires: pdo_sqlite
// ATTR_PERSISTENT reuses one connection for the same DSN and credentials, and
// destroying the last PDO object using it rolls back an open transaction
// (pdo_dbh.c: pdo_dbh_free_storage)
$dsn = 'sqlite::memory:';
$a = new PDO($dsn, null, null, [PDO::ATTR_PERSISTENT => true]);
$b = new PDO($dsn, null, null, [PDO::ATTR_PERSISTENT => true]);
$b->beginTransaction();
unset($a);
var_dump($b->inTransaction());
var_dump($b->commit());

$b->beginTransaction();
$b->exec('CREATE TABLE t (a int)');
unset($b);
$c = new PDO($dsn, null, null, [PDO::ATTR_PERSISTENT => true]);
var_dump($c->inTransaction());
var_dump($c->query("SELECT count(*) FROM sqlite_master WHERE name = 't'")->fetchColumn());
