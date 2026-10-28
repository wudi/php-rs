<?php
// requires: pdo pdo_sqlite
class Row { public $id; public $v; public function __construct() { echo "ctor\n"; } }
$d = new PDO("sqlite::memory:");
$d->exec("CREATE TABLE t(id INTEGER, grp TEXT, v TEXT)");
$d->exec("INSERT INTO t VALUES(1,'a','x'),(2,'a','y'),(3,'b','z')");
$s = $d->query("SELECT id, v FROM t");
var_dump($s->fetchAll(PDO::FETCH_CLASS, "Row"));
$s = $d->query("SELECT id, v FROM t");
var_dump($s->fetchAll(PDO::FETCH_FUNC, fn($id, $v) => "$id-$v"));
$s = $d->query("SELECT * FROM t");
var_dump($s->fetchAll(PDO::FETCH_GROUP | PDO::FETCH_COLUMN));
$s = $d->query("SELECT grp, v FROM t");
var_dump($s->fetchAll(PDO::FETCH_GROUP | PDO::FETCH_ASSOC));
$s = $d->query("SELECT id, grp, v FROM t");
var_dump($s->fetchAll(PDO::FETCH_UNIQUE | PDO::FETCH_ASSOC));
$s = $d->query("SELECT id, v FROM t");
$o = new Row();
$s->setFetchMode(PDO::FETCH_INTO, $o);
$r = $s->fetch();
var_dump($r === $o, $r->id, $r->v);
$s = $d->query("SELECT id, v FROM t");
$s->setFetchMode(PDO::FETCH_CLASS | PDO::FETCH_PROPS_LATE, "Row");
$r = $s->fetch();
var_dump($r instanceof Row, $r->id, $r->v);
$s = $d->query("SELECT id, v FROM t");
$s->setFetchMode(PDO::FETCH_COLUMN, 1);
var_dump($s->fetch(), $s->fetchAll());
$s = $d->query("SELECT id, v FROM t");
var_dump($s->fetchAll(PDO::FETCH_OBJ));
