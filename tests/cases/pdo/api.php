<?php
// requires: pdo pdo_sqlite
$d = new PDO("sqlite::memory:");
$d->exec("CREATE TABLE t(id INTEGER PRIMARY KEY, v TEXT)");
$s = $d->prepare("INSERT INTO t(v) VALUES(:v)");
$v = "one";
$s->bindParam(":v", $v);
$s->execute();
echo $d->lastInsertId(), "\n";
$v = "two";
$s->execute();
echo $d->lastInsertId(), "\n";
$s = $d->query("SELECT id, v FROM t");
var_dump($s->columnCount(), $s->rowCount());
var_dump($s->getColumnMeta(0));
var_dump($s->getColumnMeta(1)["name"]);
var_dump($s->fetchColumn(1));
var_dump($s->fetchObject());
$d->setAttribute(PDO::ATTR_DEFAULT_FETCH_MODE, PDO::FETCH_ASSOC);
$s = $d->query("SELECT * FROM t");
var_dump($s->fetch());
var_dump($s->fetchAll());
$d->setAttribute(PDO::ATTR_CASE, PDO::CASE_UPPER);
$s = $d->query("SELECT id AS ident FROM t");
var_dump($s->fetch());
var_dump($s->getColumnMeta(0)["name"]);
$d->setAttribute(PDO::ATTR_CASE, PDO::CASE_LOWER);
$s = $d->query("SELECT id AS IDENT FROM t");
var_dump($s->fetch());
