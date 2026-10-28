<?php
// requires: pdo pdo_sqlite
$d = new PDO("sqlite::memory:");
$d->setAttribute(PDO::ATTR_ERRMODE, PDO::ERRMODE_SILENT);
var_dump($d->query("SELECT * FROM nope"));
var_dump($d->errorCode());
var_dump($d->errorInfo());
$d->setAttribute(PDO::ATTR_ERRMODE, PDO::ERRMODE_WARNING);
$s = $d->prepare("SELECT * FROM nope");
var_dump($s->execute());
var_dump($s->errorCode());
$s = $d->prepare("SELECT 1");
var_dump($s->bindValue(5, 1));
var_dump($s->execute());
$d->setAttribute(PDO::ATTR_ERRMODE, PDO::ERRMODE_EXCEPTION);
try {
    $d->query("SELECT * FROM nope");
} catch (PDOException $e) {
    echo $e->getMessage(), "\n";
    var_dump($e->getCode());
    var_dump($e->errorInfo);
}
$s = $d->prepare("SELECT 1");
try {
    $s->execute([1]);
} catch (PDOException $e) {
    echo $e->getMessage(), "\n";
}
try {
    $d->beginTransaction();
    $d->beginTransaction();
} catch (PDOException $e) {
    echo $e->getMessage(), "\n";
}
var_dump($d->inTransaction());
var_dump($d->rollBack());
var_dump($d->commit());
