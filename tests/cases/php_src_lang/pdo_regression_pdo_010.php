<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/pdo_010.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$db = PDOTest::factory();

$db->exec('CREATE TABLE classtypes010(id int NOT NULL PRIMARY KEY, name VARCHAR(10) NOT NULL UNIQUE)');
$db->exec("INSERT INTO classtypes010 VALUES(0, 'stdClass')");
$db->exec("INSERT INTO classtypes010 VALUES(1, 'Test1')");
$db->exec("INSERT INTO classtypes010 VALUES(2, 'Test2')");
$db->exec('CREATE TABLE test010(id int NOT NULL PRIMARY KEY, classtype int, val VARCHAR(10), grp VARCHAR(10))');
$db->exec("INSERT INTO test010 VALUES(1, 0, 'A', 'Group1')");
$db->exec("INSERT INTO test010 VALUES(2, 1, 'B', 'Group1')");
$db->exec("INSERT INTO test010 VALUES(3, 2, 'C', 'Group2')");
$db->exec("INSERT INTO test010 VALUES(4, 3, 'D', 'Group2')");

$stmt = $db->prepare('SELECT classtypes010.name, test010.grp AS grp, test010.id AS id, test010.val AS val FROM test010 LEFT JOIN classtypes010 ON test010.classtype=classtypes010.id');

class Test1
{
    public $id;
    public $val;

    public function __construct()
    {
        echo __METHOD__ . "()\n";
    }
}

class Test2
{
    public $id;
    public $val;

    public function __construct()
    {
        echo __METHOD__ . "()\n";
    }
}

class Test3
{
    public $id;
    public $val;

    public function __construct()
    {
        echo __METHOD__ . "()\n";
    }
}


$stmt->execute();
var_dump($stmt->fetchAll(PDO::FETCH_CLASS|PDO::FETCH_CLASSTYPE|PDO::FETCH_GROUP, 'Test3'));

$stmt->execute();
var_dump($stmt->fetchAll(PDO::FETCH_CLASS|PDO::FETCH_CLASSTYPE|PDO::FETCH_UNIQUE, 'Test3'));

?>
