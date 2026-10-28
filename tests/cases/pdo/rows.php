<?php
// requires: pdo pdo_sqlite
$d = new PDO("sqlite::memory:");
$d->exec("CREATE TABLE t(a INTEGER, b TEXT)");
$d->exec("INSERT INTO t VALUES(1,'x'),(2,'y')");
$s = $d->query("SELECT a, b FROM t");
$s->setFetchMode(PDO::FETCH_LAZY);
$r = $s->fetch();
var_dump($r);
var_dump($r->b, $r->a, $r['b'], $r[0]);
var_dump(isset($r->b), isset($r->zzz), empty($r->zzz));
var_dump($r->queryString);
foreach ($s as $k => $row) {
    echo $k, ":", $row->a, "\n";
}
$s = $d->query("SELECT a, b FROM t");
foreach ($s as $k => $row) {
    echo $k, ":", $row["b"], "\n";
}
$r = $d->query("SELECT a, b FROM t")->fetch(PDO::FETCH_LAZY);
try { $r->a = 5; } catch (Error $e) { echo $e->getMessage(), "\n"; }
try { $r['a'] = 5; } catch (Error $e) { echo $e->getMessage(), "\n"; }
try { unset($r->a); } catch (Error $e) { echo $e->getMessage(), "\n"; }
try { unset($r['a']); } catch (Error $e) { echo $e->getMessage(), "\n"; }
var_dump($s instanceof PDOStatement);
