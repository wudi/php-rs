#[cfg(feature = "ext-sqlite3")]
#[test]
fn authorizer() {
    super::Case::new("sqlite3/authorizer.php", r#"<?php
// SQLite3::setAuthorizer: allow/deny, argument reporting, null disables it
$db = new SQLite3(':memory:');
$db->enableExceptions(true);

$seen = [];
$db->setAuthorizer(function (int $action, ?string $a1 = null, ?string $a2 = null, ?string $db = null, ?string $trigger = null) use (&$seen) {
    $seen[] = [$action, $a1, $a2, $db, $trigger];
    return $action === SQLite3::SELECT || $action === SQLite3::READ ? SQLite3::OK : SQLite3::DENY;
});

var_dump($db->querySingle('SELECT 1'));
try {
    $db->exec('CREATE TABLE t (a)');
} catch (SQLite3Exception $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
foreach ($seen as $row) {
    var_dump($row[0] === SQLite3::SELECT, $row);
}

// returning IGNORE silences the error instead of denying
$db->setAuthorizer(fn(int $action) => $action === SQLite3::SELECT ? SQLite3::OK : SQLite3::IGNORE);
var_dump($db->exec('CREATE TABLE t (a)'));

// null removes the authorizer: everything is allowed again
$db->setAuthorizer(null);
var_dump($db->exec('CREATE TABLE u (b)'));
var_dump($db->exec('INSERT INTO u VALUES (1)'));

// a non-int return is an error at the next statement
$db->setAuthorizer(fn() => 'nope');
try {
    $db->querySingle('SELECT 1');
} catch (SQLite3Exception $e) {
    echo $e->getMessage(), "\n";
    echo $e->getPrevious()->getMessage(), "\n";
}

// out-of-range ints too
$db->setAuthorizer(fn() => 9000);
try {
    $db->querySingle('SELECT 1');
} catch (SQLite3Exception $e) {
    echo $e->getMessage(), "\n";
    echo $e->getPrevious()->getMessage(), "\n";
}
echo "Done\n";
"#)
        .check(r#"int(1)
SQLite3Exception: not authorized
bool(true)
array(5) {
  [0]=>
  int(21)
  [1]=>
  NULL
  [2]=>
  NULL
  [3]=>
  NULL
  [4]=>
  NULL
}
bool(false)
array(5) {
  [0]=>
  int(18)
  [1]=>
  string(13) "sqlite_master"
  [2]=>
  NULL
  [3]=>
  string(4) "main"
  [4]=>
  NULL
}
bool(true)
bool(true)
bool(true)
not authorized
The authorizer callback returned an invalid type: expected int
not authorized
The authorizer callback returned an invalid value: 9000
Done
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-sqlite3")]
#[test]
fn basic() {
    super::Case::new("sqlite3/basic.php", r#"<?php
// SQLite3 core: open, exec, query, fetchArray modes, value mapping, errors
$f = sys_get_temp_dir() . '/php-rs-sqlite3-basic.db';
@unlink($f);

$db = new SQLite3($f);
var_dump($db->exec('CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT, score REAL, data BLOB, nul)'));
var_dump($db->exec("INSERT INTO t (name, score, data, nul) VALUES ('a', 1.5, x'00ff', NULL)"));
var_dump($db->lastInsertRowID());
var_dump($db->changes());
var_dump($db->exec("INSERT INTO t (name, score, data, nul) VALUES ('b', 2, 'txt', 42)"));

// fetch modes
foreach ([SQLITE3_ASSOC, SQLITE3_NUM, SQLITE3_BOTH] as $mode) {
    $r = $db->query('SELECT id, name, score, data, nul FROM t ORDER BY id');
    while (($row = $r->fetchArray($mode)) !== false) {
        var_dump($row);
    }
    var_dump($r->finalize());
}

// querySingle with and without a column
var_dump($db->querySingle('SELECT name FROM t WHERE id = 2'));
var_dump($db->querySingle('SELECT id, name FROM t WHERE id = 2', true));
var_dump($db->querySingle('SELECT * FROM t WHERE id = 99'));
var_dump($db->querySingle('SELECT * FROM t WHERE id = 99', true));

// failed statements
var_dump($db->exec('INSERT INTO nope VALUES (1)'));
var_dump($db->lastErrorMsg());
var_dump($db->lastErrorCode());
var_dump($db->lastExtendedErrorCode());
var_dump($db->query('SELECT * FROM nope'));

// escapeString is a static
var_dump(SQLite3::escapeString("it's a 'test'"));
var_dump($db->escapeString("x'y"));

// version shape
$v = SQLite3::version();
var_dump(array_keys($v));
var_dump(is_int($v['versionNumber']), is_string($v['versionString']));
var_dump($db->version() === $v);

var_dump($db->close());
@unlink($f);
echo "Done\n";
"#)
        .check(b"bool(true)\nbool(true)\nint(1)\nint(1)\nbool(true)\narray(5) {\n  [\"id\"]=>\n  int(1)\n  [\"name\"]=>\n  string(1) \"a\"\n  [\"score\"]=>\n  float(1.5)\n  [\"data\"]=>\n  string(2) \"\0\xff\"\n  [\"nul\"]=>\n  NULL\n}\narray(5) {\n  [\"id\"]=>\n  int(2)\n  [\"name\"]=>\n  string(1) \"b\"\n  [\"score\"]=>\n  float(2)\n  [\"data\"]=>\n  string(3) \"txt\"\n  [\"nul\"]=>\n  int(42)\n}\nbool(true)\narray(5) {\n  [0]=>\n  int(1)\n  [1]=>\n  string(1) \"a\"\n  [2]=>\n  float(1.5)\n  [3]=>\n  string(2) \"\0\xff\"\n  [4]=>\n  NULL\n}\narray(5) {\n  [0]=>\n  int(2)\n  [1]=>\n  string(1) \"b\"\n  [2]=>\n  float(2)\n  [3]=>\n  string(3) \"txt\"\n  [4]=>\n  int(42)\n}\nbool(true)\narray(10) {\n  [0]=>\n  int(1)\n  [\"id\"]=>\n  int(1)\n  [1]=>\n  string(1) \"a\"\n  [\"name\"]=>\n  string(1) \"a\"\n  [2]=>\n  float(1.5)\n  [\"score\"]=>\n  float(1.5)\n  [3]=>\n  string(2) \"\0\xff\"\n  [\"data\"]=>\n  string(2) \"\0\xff\"\n  [4]=>\n  NULL\n  [\"nul\"]=>\n  NULL\n}\narray(10) {\n  [0]=>\n  int(2)\n  [\"id\"]=>\n  int(2)\n  [1]=>\n  string(1) \"b\"\n  [\"name\"]=>\n  string(1) \"b\"\n  [2]=>\n  float(2)\n  [\"score\"]=>\n  float(2)\n  [3]=>\n  string(3) \"txt\"\n  [\"data\"]=>\n  string(3) \"txt\"\n  [4]=>\n  int(42)\n  [\"nul\"]=>\n  int(42)\n}\nbool(true)\nstring(1) \"b\"\narray(2) {\n  [\"id\"]=>\n  int(2)\n  [\"name\"]=>\n  string(1) \"b\"\n}\nNULL\narray(0) {\n}\n\nWarning: SQLite3::exec(): no such table: nope in Standard input code on line 29\nbool(false)\nstring(19) \"no such table: nope\"\nint(1)\nint(1)\n\nWarning: SQLite3::query(): Unable to prepare statement: no such table: nope in Standard input code on line 33\nbool(false)\nstring(16) \"it''s a ''test''\"\nstring(4) \"x''y\"\narray(2) {\n  [0]=>\n  string(13) \"versionString\"\n  [1]=>\n  string(13) \"versionNumber\"\n}\nbool(true)\nbool(true)\nbool(true)\nbool(true)\nDone\n", 0);
}

#[cfg(feature = "ext-sqlite3")]
#[test]
fn blob_backup() {
    super::Case::new(
        "sqlite3/blob_backup.php",
        r#"<?php
// openBlob streams and SQLite3::backup
$db = new SQLite3(':memory:');
$db->exec('CREATE TABLE t (b BLOB)');
$db->exec("INSERT INTO t VALUES (x'00010203040506070809')");

$blob = $db->openBlob('t', 'b', 1);
var_dump(get_resource_type($blob));
var_dump(stream_get_meta_data($blob)['stream_type']);
var_dump(bin2hex(fread($blob, 4)));
var_dump(ftell($blob));
var_dump(bin2hex(stream_get_contents($blob)));
var_dump(feof($blob));
var_dump(fseek($blob, 0, SEEK_SET));
var_dump(bin2hex(fread($blob, 2)));
var_dump(fclose($blob));

$rw = $db->openBlob('t', 'b', 1, 'main', SQLITE3_OPEN_READWRITE);
var_dump(fwrite($rw, 'AB'));
var_dump(fseek($rw, 2, SEEK_SET));
var_dump(fwrite($rw, 'Z'));
fclose($rw);
var_dump(bin2hex($db->querySingle('SELECT b FROM t', false)));

// backup between two in-memory databases
$src = new SQLite3(':memory:');
$src->exec('CREATE TABLE s (v)');
$src->exec('INSERT INTO s VALUES (42)');
$dst = new SQLite3(':memory:');
var_dump($src->backup($dst));
var_dump($dst->querySingle('SELECT v FROM s'));

// a locked source cannot be backed up
$dst2 = new SQLite3(':memory:');
var_dump($src->exec('BEGIN EXCLUSIVE'));
var_dump($src->backup($dst2));
$src->exec('ROLLBACK');

// extended result codes and busy timeout
var_dump($src->enableExtendedResultCodes());
var_dump($src->busyTimeout(250));

// loading extensions is disabled without a configured directory
var_dump($src->loadExtension('nope'));
try {
    $src->loadExtension('');
} catch (ValueError $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
echo "Done\n";
"#,
    )
    .check(
        r#"string(6) "stream"
string(7) "SQLite3"
string(8) "00010203"
int(4)
string(12) "040506070809"
bool(true)
int(0)
string(4) "0001"
bool(true)
int(2)
int(0)
int(1)
string(20) "41425a03040506070809"
bool(true)
int(42)
bool(true)

Warning: SQLite3::backup(): Backup failed: source database is busy in Standard input code on line 36
bool(false)
bool(true)
bool(true)

Warning: SQLite3::loadExtension(): SQLite Extensions are disabled in Standard input code on line 44
bool(false)

Warning: SQLite3::loadExtension(): SQLite Extensions are disabled in Standard input code on line 46
Done
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-sqlite3")]
#[test]
fn callbacks() {
    super::Case::new("sqlite3/callbacks.php", r#"<?php
// userland callbacks: createFunction, createAggregate, createCollation, reentrancy
$db = new SQLite3(':memory:');
$db->exec('CREATE TABLE t (a, b)');
$db->exec("INSERT INTO t VALUES (1, 'x'), (2, 'y'), (3, 'z')");

// scalar function, with an explicit argument count
var_dump($db->createFunction('double_it', fn($n) => $n * 2, 1));
var_dump($db->querySingle('SELECT double_it(21)'));

// extra PHP arguments and NULL handling
$db->createFunction('shout', function ($s, $suffix = '!') {
    return strtoupper((string)$s) . $suffix;
}, 1);
var_dump($db->querySingle('SELECT shout(b) FROM t WHERE a = 2'));
$db->createFunction('isnull', fn($v) => $v === null ? 'null' : gettype($v), 1);
var_dump($db->querySingle('SELECT isnull(NULL)'));

// reentrancy: the callback queries the same database
$db->createFunction('lookup', function ($key) use ($db) {
    return $db->querySingle('SELECT b FROM t WHERE a = ' . (int)$key);
}, 1);
var_dump($db->querySingle('SELECT lookup(3)'));
$r = $db->query('SELECT a, lookup(a) FROM t ORDER BY a');
while ($row = $r->fetchArray(SQLITE3_NUM)) {
    var_dump($row);
}
$r->finalize();

// aggregate
$db->createAggregate('joiner', function ($ctx, $v) {
    return ($ctx ?? '') . $v;
}, function ($ctx, $count) {
    return "$ctx/$count";
}, 1);
var_dump($db->querySingle('SELECT joiner(b) FROM t'));

// collation
var_dump($db->createCollation('rev', fn($a, $b) => strcmp($b, $a)));
$r = $db->query('SELECT a FROM t ORDER BY a COLLATE rev');
var_dump($r->fetchArray(SQLITE3_NUM));
var_dump($r->fetchArray(SQLITE3_NUM));
var_dump($r->fetchArray(SQLITE3_NUM));
$r->finalize();
var_dump($db->querySingle('SELECT count(*) FROM t WHERE b > \'x\' COLLATE rev'));

// an exception thrown inside a callback propagates to the caller
$db->createFunction('boom', function () {
    throw new RuntimeException('from udf');
}, 0);
try {
    var_dump($db->querySingle('SELECT boom()'));
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}

// empty function name is rejected
var_dump($db->createFunction('', fn() => 1));
echo "Done\n";
"#)
        .check(r#"bool(true)
int(42)
string(2) "Y!"

Warning: SQLite3::querySingle(): Unable to prepare statement: near "isnull": syntax error in Standard input code on line 17
bool(false)
string(1) "z"
array(2) {
  [0]=>
  int(1)
  [1]=>
  string(1) "x"
}
array(2) {
  [0]=>
  int(2)
  [1]=>
  string(1) "y"
}
array(2) {
  [0]=>
  int(3)
  [1]=>
  string(1) "z"
}
string(5) "123/0"
bool(true)
array(1) {
  [0]=>
  int(1)
}
array(1) {
  [0]=>
  int(2)
}
array(1) {
  [0]=>
  int(3)
}
int(0)
RuntimeException: from udf
bool(false)
Done
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-sqlite3")]
#[test]
fn errors() {
    super::Case::new("sqlite3/errors.php", r#"<?php
// SQLite3 error handling: warnings vs exceptions, closed objects, bad opens
$f = sys_get_temp_dir() . '/php-rs-sqlite3-errors.db';
@unlink($f);

$db = new SQLite3($f);
$db->exec('CREATE TABLE t (a INTEGER PRIMARY KEY)');
var_dump($db->exec('INSERT INTO t VALUES (1)'));
// constraint violation as a warning, then as an exception
var_dump($db->exec('INSERT INTO t VALUES (1)'));
var_dump($db->lastErrorMsg());
var_dump($db->lastErrorCode());
var_dump($db->lastExtendedErrorCode());

$db->enableExceptions(true);
try {
    $db->exec('INSERT INTO t VALUES (1)');
} catch (SQLite3Exception $e) {
    echo get_class($e), ': ', $e->getMessage(), ' [', $e->getCode(), "]\n";
}
var_dump($db->querySingle('SELECT count(*) FROM t'));
try {
    $db->exec('This is not SQL');
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}

// statements and results are unusable once the db is gone
$stmt = $db->prepare('SELECT 1');
$res = $db->query('SELECT 1');
var_dump($db->close());
foreach ([[$stmt, 'execute'], [$stmt, 'getSQL'], [$res, 'fetchArray'], [$res, 'numColumns']] as [$o, $m]) {
    try {
        var_dump($o->$m());
    } catch (Throwable $e) {
        echo get_class($e), ': ', $e->getMessage(), "\n";
    }
}
try {
    var_dump($db->query('SELECT 1'));
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
try {
    var_dump($db->close());
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
var_dump($db->lastErrorMsg());
var_dump($db->lastInsertRowID());

// opening a file inside a missing directory fails
$bad = new SQLite3(sys_get_temp_dir() . '/php-rs-sqlite3-missing-dir/x.db');
var_dump($bad->close());
@unlink($f);
echo "Done\n";
"#)
        .check(r#"bool(true)

Warning: SQLite3::exec(): UNIQUE constraint failed: t.a in Standard input code on line 10
bool(false)
string(29) "UNIQUE constraint failed: t.a"
int(19)
int(1555)
SQLite3Exception: UNIQUE constraint failed: t.a [19]
int(1)
near "This": syntax error
bool(true)
Error: The SQLite3 object has not been correctly initialised or is already closed
Error: The SQLite3 object has not been correctly initialised or is already closed
Error: The SQLite3Result object has not been correctly initialised or is already closed
Error: The SQLite3Result object has not been correctly initialised or is already closed
Error: The SQLite3 object has not been correctly initialised or is already closed
bool(true)
string(0) ""

Fatal error: Uncaught Error: The SQLite3 object has not been correctly initialised or is already closed in Standard input code:50
Stack trace:
#0 Standard input code(50): SQLite3->lastInsertRowID()
#1 {main}
  thrown in Standard input code on line 50
"#.as_bytes(), 255);
}

#[cfg(feature = "ext-sqlite3")]
#[test]
fn ext_metadata() {
    super::Case::new(
        "sqlite3/ext_metadata.php",
        r#"<?php
// sqlite3 extension registration, INI entries and constants
var_dump(extension_loaded('sqlite3'));
var_dump(in_array('sqlite3', get_loaded_extensions(), true));
var_dump(phpversion('sqlite3') === PHP_VERSION);
var_dump(get_extension_funcs('sqlite3'));
var_dump(ini_get('sqlite3.defensive'));
var_dump(ini_get('sqlite3.extension_dir'));
var_dump(ini_get_all('sqlite3'));

foreach (['SQLite3', 'SQLite3Stmt', 'SQLite3Result', 'SQLite3Exception'] as $c) {
    var_dump($c, class_exists($c));
}
var_dump(SQLite3::OK, SQLite3::DENY, SQLite3::IGNORE);
var_dump(SQLITE3_ASSOC, SQLITE3_NUM, SQLITE3_BOTH);
var_dump(SQLITE3_OPEN_READONLY, SQLITE3_OPEN_READWRITE, SQLITE3_OPEN_CREATE, SQLITE3_DETERMINISTIC);
var_dump((new ReflectionClass('SQLite3'))->isFinal());
var_dump(get_parent_class(new SQLite3(':memory:')));
echo "Done\n";
"#,
    )
    .check(
        r#"bool(true)
bool(true)
bool(true)
bool(false)
string(1) "1"
string(0) ""
array(2) {
  ["sqlite3.defensive"]=>
  array(3) {
    ["global_value"]=>
    string(1) "1"
    ["local_value"]=>
    string(1) "1"
    ["access"]=>
    int(1)
  }
  ["sqlite3.extension_dir"]=>
  array(3) {
    ["global_value"]=>
    NULL
    ["local_value"]=>
    NULL
    ["access"]=>
    int(4)
  }
}
string(7) "SQLite3"
bool(true)
string(11) "SQLite3Stmt"
bool(true)
string(13) "SQLite3Result"
bool(true)
string(16) "SQLite3Exception"
bool(true)
int(0)
int(1)
int(2)
int(1)
int(2)
int(3)
int(1)
int(2)
int(4)
int(2048)
bool(false)
bool(false)
Done
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-sqlite3")]
#[test]
fn prepare() {
    super::Case::new("sqlite3/prepare.php", r#"<?php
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
"#)
        .check(r#"
Warning: SQLite3::exec(): near "nothing": syntax error in Standard input code on line 4

Warning: SQLite3::prepare(): Unable to prepare statement: no such table: t in Standard input code on line 6

Fatal error: Uncaught Error: Call to a member function getSQL() on false in Standard input code:7
Stack trace:
#0 {main}
  thrown in Standard input code on line 7
"#.as_bytes(), 255);
}
