#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn api() {
    super::Case::new(
        "pdo/api.php",
        r#"<?php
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
var_dump($d == $d, $d == new PDO("sqlite::memory:"));
$s1 = $d->prepare("SELECT 1");
$s2 = $d->prepare("SELECT 1");
var_dump($s1 == $s2, $s1 == $s1, $s1 <=> $s1);
"#,
    )
    .check(
        r#"1
2
int(2)
int(0)
array(8) {
  ["native_type"]=>
  string(7) "integer"
  ["pdo_type"]=>
  int(1)
  ["sqlite:decl_type"]=>
  string(7) "INTEGER"
  ["table"]=>
  string(1) "t"
  ["flags"]=>
  array(0) {
  }
  ["name"]=>
  string(2) "id"
  ["len"]=>
  int(-1)
  ["precision"]=>
  int(0)
}
string(1) "v"
string(3) "one"
object(stdClass)#@ID2@ (2) {
  ["id"]=>
  int(2)
  ["v"]=>
  string(3) "two"
}
array(2) {
  ["id"]=>
  int(1)
  ["v"]=>
  string(3) "one"
}
array(1) {
  [0]=>
  array(2) {
    ["id"]=>
    int(2)
    ["v"]=>
    string(3) "two"
  }
}
array(1) {
  ["IDENT"]=>
  int(1)
}
string(5) "IDENT"
array(1) {
  ["ident"]=>
  int(1)
}
bool(true)
bool(false)
bool(false)
bool(true)
int(0)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn basic() {
    super::Case::new(
        "pdo/basic.php",
        r#"<?php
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
"#,
    )
    .check(
        r#"array(2) {
  ["a"]=>
  int(1)
  ["b"]=>
  string(1) "x"
}
array(2) {
  [0]=>
  array(2) {
    [0]=>
    int(1)
    [1]=>
    string(1) "x"
  }
  [1]=>
  array(2) {
    [0]=>
    int(2)
    [1]=>
    NULL
  }
}
array(2) {
  [0]=>
  string(1) "x"
  [1]=>
  NULL
}
array(2) {
  [1]=>
  string(1) "x"
  [2]=>
  NULL
}
object(stdClass)#@ID4@ (2) {
  ["a"]=>
  int(1)
  ["b"]=>
  string(1) "x"
}
string(1) "2"
string(7) "'it''s'"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn callbacks() {
    super::Case::new("pdo/callbacks.php", r#"<?php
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
"#)
        .check(r#"
Deprecated: Method PDO::sqliteCreateFunction() is deprecated since 8.5, use Pdo\Sqlite::createFunction() instead in Standard input code on line 16
int(42)

Deprecated: Method PDO::sqliteCreateFunction() is deprecated since 8.5, use Pdo\Sqlite::createFunction() instead in Standard input code on line 19
string(3) "a+3"
array(2) {
  [0]=>
  string(1) "a"
  [1]=>
  int(3)
}

Deprecated: Method PDO::sqliteCreateCollation() is deprecated since 8.5, use Pdo\Sqlite::createCollation() instead in Standard input code on line 25
array(2) {
  [0]=>
  string(2) "aa"
  [1]=>
  string(2) "ab"
}

Deprecated: Method PDO::sqliteCreateAggregate() is deprecated since 8.5, use Pdo\Sqlite::createAggregate() instead in Standard input code on line 10

Fatal error: Uncaught Error: Attempt to assign property "n" on null in Standard input code:6
Stack trace:
#0 [internal function]: Counter->step(NULL, 1, 1)
#1 Standard input code(32): PDO->query('SELECT mycnt(x)...')
#2 {main}
  thrown in Standard input code on line 6
"#.as_bytes(), 255);
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn dsn_uri() {
    super::Case::new("pdo/dsn_uri.php", r#"<?php
// requires: pdo_sqlite
// a `uri:` DSN is opened through PHP's streams (so `file://` works) and only
// the first line is used (pdo_dbh.c:dsn_from_uri / php_stream_get_line)
$f = tempnam(sys_get_temp_dir(), 'pdo-uri');
file_put_contents($f, 'sqlite:' . sys_get_temp_dir() . '/pdo-uri-db.sqlite');
$db = new PDO('uri:file://' . $f);
echo get_class($db), "\n";

// an empty file reads as no DSN at all
file_put_contents($f, '');
try {
    new PDO('uri:file://' . $f);
} catch (PDOException $e) {
    echo $e->getMessage(), "\n";
}
unlink($f);
@unlink(sys_get_temp_dir() . '/pdo-uri-db.sqlite');
"#)
        .check(r#"
Deprecated: Looking up the DSN from a URI is deprecated due to possible security concerns with DSNs coming from remote URIs in Standard input code on line 7
PDO

Deprecated: Looking up the DSN from a URI is deprecated due to possible security concerns with DSNs coming from remote URIs in Standard input code on line 13
PDO::__construct(): Argument #1 ($dsn) must be a valid data source URI
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn fetch_modes() {
    super::Case::new(
        "pdo/fetch_modes.php",
        r#"<?php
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
"#,
    )
    .check(
        r#"ctor
ctor
ctor
array(3) {
  [0]=>
  object(Row)#@ID3@ (2) {
    ["id"]=>
    int(1)
    ["v"]=>
    string(1) "x"
  }
  [1]=>
  object(Row)#@ID4@ (2) {
    ["id"]=>
    int(2)
    ["v"]=>
    string(1) "y"
  }
  [2]=>
  object(Row)#@ID5@ (2) {
    ["id"]=>
    int(3)
    ["v"]=>
    string(1) "z"
  }
}
array(3) {
  [0]=>
  string(3) "1-x"
  [1]=>
  string(3) "2-y"
  [2]=>
  string(3) "3-z"
}
array(3) {
  [1]=>
  array(1) {
    [0]=>
    string(1) "a"
  }
  [2]=>
  array(1) {
    [0]=>
    string(1) "a"
  }
  [3]=>
  array(1) {
    [0]=>
    string(1) "b"
  }
}
array(2) {
  ["a"]=>
  array(2) {
    [0]=>
    array(1) {
      ["v"]=>
      string(1) "x"
    }
    [1]=>
    array(1) {
      ["v"]=>
      string(1) "y"
    }
  }
  ["b"]=>
  array(1) {
    [0]=>
    array(1) {
      ["v"]=>
      string(1) "z"
    }
  }
}
array(3) {
  [1]=>
  array(2) {
    ["grp"]=>
    string(1) "a"
    ["v"]=>
    string(1) "x"
  }
  [2]=>
  array(2) {
    ["grp"]=>
    string(1) "a"
    ["v"]=>
    string(1) "y"
  }
  [3]=>
  array(2) {
    ["grp"]=>
    string(1) "b"
    ["v"]=>
    string(1) "z"
  }
}
ctor
bool(true)
int(1)
string(1) "x"
ctor
bool(true)
int(1)
string(1) "x"
string(1) "x"
array(2) {
  [0]=>
  string(1) "y"
  [1]=>
  string(1) "z"
}
array(3) {
  [0]=>
  object(stdClass)#@ID3@ (2) {
    ["id"]=>
    int(1)
    ["v"]=>
    string(1) "x"
  }
  [1]=>
  object(stdClass)#@ID6@ (2) {
    ["id"]=>
    int(2)
    ["v"]=>
    string(1) "y"
  }
  [2]=>
  object(stdClass)#@ID7@ (2) {
    ["id"]=>
    int(3)
    ["v"]=>
    string(1) "z"
  }
}
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn lob() {
    super::Case::new("pdo/lob.php", r#"<?php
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
"#)
        .check(b"bool(true)\nbool(true)\nstring(8) \"resource\"\nstring(6) \"stream\"\narray(7) {\n  [\"timed_out\"]=>\n  bool(false)\n  [\"blocked\"]=>\n  bool(true)\n  [\"eof\"]=>\n  bool(false)\n  [\"stream_type\"]=>\n  string(6) \"MEMORY\"\n  [\"mode\"]=>\n  string(2) \"rb\"\n  [\"unread_bytes\"]=>\n  int(0)\n  [\"seekable\"]=>\n  bool(true)\n}\nint(3)\nstring(3) \"\x01\x02\x03\"\nbool(true)\nint(3)\nbool(false)\nint(0)\nstring(2) \"\x02\x03\"\nbool(true)\nint(0)\nstring(0) \"\"\nNULL\nbool(true)\nstring(7) \"integer\"\nint(42)\narray(4) {\n  [\"b\"]=>\n  string(3) \"\x01\x02\x03\"\n  [0]=>\n  string(3) \"\x01\x02\x03\"\n  [\"s\"]=>\n  string(2) \"hi\"\n  [1]=>\n  string(2) \"hi\"\n}\nbool(true)\nstring(6) \"string\"\nstring(6) \"string\"\narray(3) {\n  [0]=>\n  string(6) \"string\"\n  [1]=>\n  string(6) \"string\"\n  [2]=>\n  string(4) \"NULL\"\n}\n", 0);
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn persistent_reuse() {
    super::Case::new(
        "pdo/persistent_reuse.php",
        r#"<?php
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
"#,
    )
    .check(b"bool(true)\nbool(true)\nbool(false)\nint(0)\n", 0);
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn rows() {
    super::Case::new(
        "pdo/rows.php",
        r#"<?php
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
"#,
    )
    .check(
        r#"object(PDORow)#@ID3@ (3) {
  ["queryString"]=>
  string(18) "SELECT a, b FROM t"
  ["a"]=>
  int(1)
  ["b"]=>
  string(1) "x"
}
string(1) "x"
int(1)
string(1) "x"
int(1)
bool(true)
bool(false)
bool(true)
string(18) "SELECT a, b FROM t"
0:2
0:x
1:y
Cannot write to PDORow property
Cannot write to PDORow offset
Cannot unset PDORow property
Cannot unset PDORow offset
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn sqlite_callback_int64() {
    super::Case::new(
        "pdo/sqlite_callback_int64.php",
        r#"<?php
// requires: pdo_sqlite

$db = new Pdo\Sqlite('sqlite::memory:');
$db->createFunction('pass_int', static fn (int $value): int => $value, 1);
$db->createAggregate(
    'collect_ints',
    static fn ($context, int $row, int $value): string =>
        ($context === null ? '' : "$context,") . "$row=$value",
    static fn ($context): ?string => $context,
    1
);

$db->exec('CREATE TABLE readings (value INTEGER)');
$insert = $db->prepare('INSERT INTO readings VALUES (:value)');
$select = $db->prepare('SELECT pass_int(:value)');
foreach ([10, 2147483648, -2147483649, PHP_INT_MIN, PHP_INT_MAX] as $value) {
    $select->bindValue(':value', $value, PDO::PARAM_INT);
    $select->execute();
    var_dump($select->fetchColumn() === $value);
    $select->closeCursor();

    $insert->bindValue(':value', $value, PDO::PARAM_INT);
    $insert->execute();
}
var_dump($db->query('SELECT collect_ints(value) FROM readings')->fetchColumn());
"#,
    )
    .check(
        r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
string(76) "1=10,2=2147483648,3=-2147483649,4=-9223372036854775808,5=9223372036854775807"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn statement() {
    super::Case::new("pdo/statement.php", r#"<?php
// requires: pdo pdo_sqlite
$d = new PDO("sqlite::memory:");
$d->setAttribute(PDO::ATTR_ERRMODE, PDO::ERRMODE_EXCEPTION);
$d->exec("CREATE TABLE t(a INTEGER, b TEXT)");
$s = $d->prepare("SELECT :x AS x, ? AS y");
$x = 7;
$s->bindValue(":x", $x, PDO::PARAM_INT);
$s->bindValue(1, "hi");
var_dump($s->execute());
var_dump($s->fetch(PDO::FETCH_ASSOC));
$x = 8;
var_dump($s->execute());
var_dump($s->fetch(PDO::FETCH_NUM));
var_dump($s->rowCount());
$s = $d->prepare("INSERT INTO t VALUES(:a, :b)");
$v = 1;
$s->bindParam(":a", $v);
$s->bindParam(":b", $v);
$v = "first";
$s->execute();
$v = "second";
$s->execute();
var_dump($d->query("SELECT * FROM t")->fetchAll(PDO::FETCH_ASSOC));
var_dump($d->exec("UPDATE t SET b = 'x'"));
var_dump($d->beginTransaction(), $d->inTransaction());
var_dump($d->exec("INSERT INTO t VALUES(2, 'y')"));
var_dump($d->rollBack(), $d->inTransaction());
var_dump($d->query("SELECT count(*) FROM t")->fetchColumn());
var_dump($d->beginTransaction(), $d->commit(), $d->inTransaction());
ob_start();
$s = $d->prepare("SELECT :a, ?");
$s->bindValue(":a", 1);
$s->debugDumpParams();
$dump = ob_get_clean();
echo str_replace("\n", "|", $dump), "\n";
$s = $d->prepare("SELECT * FROM nope_tbl");
var_dump($s->execute());
"#)
        .check(r#"bool(true)
array(2) {
  ["x"]=>
  string(2) "hi"
  ["y"]=>
  NULL
}
bool(true)
array(2) {
  [0]=>
  string(2) "hi"
  [1]=>
  NULL
}
int(0)
array(2) {
  [0]=>
  array(2) {
    ["a"]=>
    string(5) "first"
    ["b"]=>
    string(5) "first"
  }
  [1]=>
  array(2) {
    ["a"]=>
    string(6) "second"
    ["b"]=>
    string(6) "second"
  }
}
int(2)
bool(true)
bool(true)
int(1)
bool(true)
bool(false)
int(2)
bool(true)
bool(true)
bool(false)
SQL: [12] SELECT :a, ?|Params:  1|Key: Name: [2] :a|paramno=-1|name=[2] ":a"|is_param=1|param_type=2|

Fatal error: Uncaught PDOException: SQLSTATE[HY000]: General error: 1 no such table: nope_tbl in Standard input code:37
Stack trace:
#0 Standard input code(37): PDO->prepare('SELECT * FROM n...')
#1 {main}
  thrown in Standard input code on line 37
"#.as_bytes(), 255);
}
