<?php
// requires: pdo pdo_sqlite
$d = new PDO("sqlite::memory:");
$d->exec("CREATE TABLE t(a INTEGER, b TEXT)");
$s = $d->prepare("INSERT INTO t VALUES(?,?)");
$s->execute([1, "x"]);
$s->execute([2, null]);
var_dump($d->query("SELECT * FROM t")->fetch(PDO::FETCH_ASSOC));
var_dump($d->query("SELECT * FROM t")->fetchAll(PDO::FETCH_NUM));
var_dump($d->query("SELECT * FROM t")->fetchAll(PDO::FETCH_COLUMN, 1));
var_dump($d->query("SELECT a, b FROM t")->fetchAll(PDO::FETCH_KEY_PAIR));
$st = $d->query("SELECT * FROM t");
var_dump($st->fetch(PDO::FETCH_OBJ));
var_dump($d->lastInsertId());
var_dump($d->quote("it's"));
