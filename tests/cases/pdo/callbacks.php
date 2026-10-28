<?php
// requires: pdo pdo_sqlite
class Counter {
    private $total = 0;
    private function step($ctx, $row) {
        $ctx->n = ($ctx->n ?? 0) + 1;
        return $row;
    }
    public function register($db) {
        $db->sqliteCreateAggregate("mycnt", [$this, "step"], function ($ctx) {
            return $ctx->n ?? 0;
        });
    }
}
$d = new PDO("sqlite::memory:");
$d->sqliteCreateFunction("twice", fn($x) => $x * 2, 1);
var_dump($d->query("SELECT twice(21)")->fetchColumn());
$seen = null;
$d->sqliteCreateFunction("note", function ($a, $b) use (&$seen) {
    $seen = [$a, $b];
    return "$a+$b";
}, 2);
var_dump($d->query("SELECT note('a', 3)")->fetchColumn());
var_dump($seen);
$d->sqliteCreateCollation("rev", fn($a, $b) => strcmp(strrev($a), strrev($b)));
$d->exec("CREATE TABLE t(v TEXT)");
$d->exec("INSERT INTO t VALUES('ab'),('aa')");
var_dump($d->query("SELECT v FROM t ORDER BY v COLLATE rev")->fetchAll(PDO::FETCH_COLUMN));
(new Counter())->register($d);
$d->exec("CREATE TABLE n(x)");
$d->exec("INSERT INTO n VALUES(1),(2),(3)");
var_dump($d->query("SELECT mycnt(x) FROM n")->fetchColumn());
