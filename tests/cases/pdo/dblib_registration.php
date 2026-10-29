<?php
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
