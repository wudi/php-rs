#[cfg(all(feature = "ext-pdo-dblib", feature = "ext-pdo-sqlite"))]
#[test]
fn dblib_registration() {
    super::assert_php(
        r#"<?php
// requires: pdo_dblib pdo_sqlite
// PDO::getAvailableDrivers() is not compared here: the reference build also
// ships mysql/odbc/pgsql, which php-rs has not ported.
var_dump(extension_loaded("pdo_dblib"));
$r = new ReflectionClass(Pdo\Dblib::class);
var_dump($r->getParentClass()->getName());
$c = $r->getConstants();
var_dump(
    $c["ATTR_CONNECTION_TIMEOUT"],
    $c["ATTR_QUERY_TIMEOUT"],
    $c["ATTR_STRINGIFY_UNIQUEIDENTIFIER"],
    $c["ATTR_VERSION"],
    $c["ATTR_TDS_VERSION"],
    $c["ATTR_SKIP_EMPTY_ROWSETS"],
    $c["ATTR_DATETIME_CONVERT"],
);
// the deprecated PDO::DBLIB_* aliases live on PDO only
var_dump(PDO::DBLIB_ATTR_VERSION);
try {
    new Pdo\Dblib("sqlite::memory:");
} catch (PDOException $e) {
    echo $e->getMessage(), "\n";
}
try {
    Pdo\Dblib::connect("sqlite::memory:");
} catch (PDOException $e) {
    echo $e->getMessage(), "\n";
}
try {
    new PDO("nosuchdriver:");
} catch (PDOException $e) {
    echo $e->getMessage(), "\n";
}
"#,
        r#"bool(true)
string(3) "PDO"
int(1000)
int(1001)
int(1002)
int(1003)
int(1004)
int(1005)
int(1006)

Deprecated: Constant PDO::DBLIB_ATTR_VERSION is deprecated since 8.5, use Pdo\Dblib::ATTR_VERSION instead in /case.php on line 19
int(1003)
Pdo\Dblib::__construct() cannot be used for connecting to the "sqlite" driver, either call Pdo\Sqlite::__construct() or PDO::__construct() instead
Pdo\Dblib::connect() cannot be used for connecting to the "sqlite" driver, either call Pdo\Sqlite::connect() or PDO::connect() instead
could not find driver
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn driver_methods() {
    super::assert_php(
        r#"<?php
// requires: pdo_sqlite
// driver-specific PDO methods hang off the connection object, not the class:
// get_class_methods() never lists them and a connection only answers its own
// driver's (pdo_dbh.c: pdo_hash_methods / dbh_method_get)
$db = new PDO('sqlite::memory:');
var_dump(in_array('sqliteCreateFunction', get_class_methods('PDO')));
var_dump(method_exists($db, 'sqliteCreateFunction'));
var_dump(method_exists('PDO', 'sqliteCreateFunction'));
var_dump(is_callable([$db, 'sqliteCreateFunction']));
var_dump(is_callable([$db, 'pgsqlGetPid']));
var_dump($db->sqliteCreateFunction('f', fn($x) => $x * 2));
var_dump($db->query('SELECT f(21)')->fetchColumn());
"#,
        r#"bool(false)
bool(true)
bool(false)
bool(true)
bool(false)

Deprecated: Method PDO::sqliteCreateFunction() is deprecated since 8.5, use Pdo\Sqlite::createFunction() instead in /case.php on line 12
bool(true)
int(42)
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn error_handler_fiber() {
    super::assert_php(
        r#"<?php
// requires: pdo pdo_sqlite
$db = new PDO('sqlite::memory:');
$db->setAttribute(PDO::ATTR_ERRMODE, PDO::ERRMODE_WARNING);
set_error_handler(function ($level, $message) use ($db) {
    echo $level, ': ', $message, "\n";
    echo 'nested query: ', $db->query('SELECT 42')->fetchColumn(), "\n";
    Fiber::suspend('paused');
    echo "resumed\n";
    return true;
});
$fiber = new Fiber(function () use ($db) {
    var_dump($db->getAttribute(-100));
    var_dump($db->errorCode());
});
var_dump($fiber->start());
$fiber->resume();
restore_error_handler();

$db->setAttribute(PDO::ATTR_ERRMODE, PDO::ERRMODE_EXCEPTION);
try {
    $db->getAttribute(-100);
} catch (PDOException $e) {
    var_dump($e->getMessage(), $e->errorInfo);
}
"#,
        r#"2: PDO::getAttribute(): SQLSTATE[IM001]: Driver does not support this function: driver does not support that attribute
nested query: 42
string(6) "paused"
resumed
bool(false)
string(5) "00000"
string(94) "SQLSTATE[IM001]: Driver does not support this function: driver does not support that attribute"
array(2) {
  [0]=>
  string(5) "IM001"
  [1]=>
  int(0)
}
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn errors() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"bool(false)
string(5) "HY000"
array(3) {
  [0]=>
  string(5) "HY000"
  [1]=>
  int(1)
  [2]=>
  string(19) "no such table: nope"
}

Warning: PDO::prepare(): SQLSTATE[HY000]: General error: 1 no such table: nope in /case.php on line 9

Fatal error: Uncaught Error: Call to a member function execute() on false in /case.php:10
Stack trace:
#0 {main}
  thrown in /case.php on line 10
"#.as_bytes(),
        255,
    );
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn fetch_override_preserves_default() {
    super::assert_php(
        r#"<?php
// requires: pdo pdo_sqlite
$db=new PDO('sqlite::memory:');
$s=$db->prepare("select 1 as a union all select 2");
$o=new stdClass;
$s->setFetchMode(PDO::FETCH_INTO,$o);
$s->execute();
var_dump($s->fetchAll(PDO::FETCH_ASSOC));
$s->execute();
var_dump($s->fetch() === $o, $o);
"#,
        r#"array(2) {
  [0]=>
  array(1) {
    ["a"]=>
    int(1)
  }
  [1]=>
  array(1) {
    ["a"]=>
    int(2)
  }
}
bool(true)
object(stdClass)#3 (1) {
  ["a"]=>
  int(1)
}
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-pdo-mysql")]
#[test]
fn mysql_constants() {
    super::assert_php(
        r#"<?php
// requires: pdo_mysql
// ATTR_MAX_BUFFER_SIZE and friends sit in an `#ifndef PDO_USE_MYSQLND` block:
// a mysqlnd build does not declare them, so the class must not have them
$r = new ReflectionClass('Pdo\Mysql');
var_dump($r->hasConstant('ATTR_MAX_BUFFER_SIZE'));
var_dump($r->hasConstant('ATTR_READ_DEFAULT_FILE'));
var_dump($r->hasConstant('ATTR_READ_DEFAULT_GROUP'));
var_dump($r->hasConstant('ATTR_INIT_COMMAND'));
var_dump(Pdo\Mysql::ATTR_INIT_COMMAND);
"#,
        b"bool(false)\nbool(false)\nbool(false)\nbool(true)\nint(1002)\n",
        0,
    );
}

#[cfg(feature = "ext-pdo-sqlite")]
#[test]
fn reentrant_bind() {
    super::assert_php(
        r#"<?php
// requires: pdo pdo_sqlite
// A parameter __toString() during execute must not rebind, re-execute, or
// close the statement while parameter hooks are running.
class Rebind {
    public function __construct(private PDOStatement $stmt) {}
    public function __toString() {
        try {
            $this->stmt->bindValue(1, 'x');
            echo "bindValue: no error\n";
        } catch (Error $e) {
            echo $e::class, ": ", $e->getMessage(), "\n";
        }
        return 'rebind';
    }
}

class Reexec {
    public function __construct(private PDOStatement $stmt) {}
    public function __toString() {
        try {
            $this->stmt->execute(['x', 'y']);
            echo "execute: no error\n";
        } catch (Error $e) {
            echo $e::class, ": ", $e->getMessage(), "\n";
        }
        return 'reexec';
    }
}

class Reclose {
    public function __construct(private PDOStatement $stmt) {}
    public function __toString() {
        try {
            $this->stmt->closeCursor();
            echo "closeCursor: no error\n";
        } catch (Error $e) {
            echo $e::class, ": ", $e->getMessage(), "\n";
        }
        return 'reclose';
    }
}

$db = new PDO('sqlite::memory:');

echo "bindValue:\n";
$stmt = $db->prepare('SELECT ?, ?');
$p1 = 'placeholder';
$p2 = 'second';
$stmt->bindParam(1, $p1);
$stmt->bindParam(2, $p2);
$p1 = new Rebind($stmt);
try {
    $stmt->execute();
    echo "execute after bindValue: no error\n";
} catch (Throwable $e) {
    echo $e::class, ": ", $e->getMessage(), "\n";
}

echo "execute:\n";
$stmt = $db->prepare('SELECT ?, ?');
$p1 = 'placeholder';
$p2 = 'second';
$stmt->bindParam(1, $p1);
$stmt->bindParam(2, $p2);
$p1 = new Reexec($stmt);
try {
    $stmt->execute();
    echo "execute after execute: no error\n";
} catch (Throwable $e) {
    echo $e::class, ": ", $e->getMessage(), "\n";
}

echo "closeCursor:\n";
$stmt = $db->prepare('SELECT ?, ?');
$p1 = 'placeholder';
$p2 = 'second';
$stmt->bindParam(1, $p1);
$stmt->bindParam(2, $p2);
$p1 = new Reclose($stmt);
try {
    $stmt->execute();
    echo "execute after closeCursor: no error\n";
} catch (Throwable $e) {
    echo $e::class, ": ", $e->getMessage(), "\n";
}

echo "done\n";
"#,
        r#"bindValue:
Error: Cannot modify a PDOStatement while parameter hooks are running
execute after bindValue: no error
execute:
Error: Cannot modify a PDOStatement while parameter hooks are running
execute after execute: no error
closeCursor:
Error: Cannot modify a PDOStatement while parameter hooks are running
execute after closeCursor: no error
done
"#
        .as_bytes(),
        0,
    );
}
