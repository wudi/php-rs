<?php
// requires: pdo pdo_sqlite
$d = new PDO("sqlite::memory:");
$d->exec("CREATE TABLE t (b BLOB, s TEXT, n INTEGER)");
$d->exec("INSERT INTO t VALUES (x'010203', 'hi', 42), (x'', NULL, 0), (NULL, 'z', 7)");

// a bound LOB column is a read-only memory stream, not the raw bytes
$s = $d->query("SELECT b FROM t");
$out = null;
$s->bindColumn(1, $out, PDO::PARAM_LOB);
var_dump($s->fetch(PDO::FETCH_BOUND), is_resource($out), gettype($out));
var_dump(get_resource_type($out), stream_get_meta_data($out));
var_dump(fstat($out)['size'], stream_get_contents($out));
var_dump(feof($out), ftell($out), fwrite($out, "zz"));
rewind($out);
var_dump(fseek($out, 1), fread($out, 2));

// an empty blob is a zero-length stream, a NULL blob stays NULL
$s->fetch(PDO::FETCH_BOUND);
var_dump(is_resource($out), fstat($out)['size'], stream_get_contents($out));
$s->fetch(PDO::FETCH_BOUND);
var_dump($out);

// only a string is wrapped: TEXT wraps too, INTEGER passes through
$s = $d->query("SELECT s, n FROM t");
$a = $b = null;
$s->bindColumn(1, $a, PDO::PARAM_LOB);
$s->bindColumn(2, $b, PDO::PARAM_LOB);
$s->fetch(PDO::FETCH_BOUND);
var_dump(is_resource($a), gettype($b), $b);

// untyped bound columns and the row modes keep the plain string
$s = $d->query("SELECT b, s FROM t");
$c = null;
$s->bindColumn("b", $c, PDO::PARAM_LOB);
$row = $s->fetch(PDO::FETCH_BOTH);
var_dump($row, is_resource($c));
$s = $d->query("SELECT b FROM t");
$u = null;
$s->bindColumn(1, $u);
$s->fetch(PDO::FETCH_BOUND);
var_dump(gettype($u));

// fetchColumn and fetchAll(COLUMN) never apply the bound type
$s = $d->query("SELECT b FROM t");
var_dump(gettype($s->fetchColumn(0)));
$s = $d->query("SELECT b FROM t");
var_dump(array_map('gettype', $s->fetchAll(PDO::FETCH_COLUMN, 0)));
