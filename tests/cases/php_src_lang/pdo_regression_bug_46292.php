<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/bug_46292.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$pdoDb = PDOTest::factory();

class myclass {
    public $val;
    public string $group_name;

    public function __construct() {
        printf("%s()\n", __METHOD__);
    }
}

class myclass2 extends myclass { }

$pdoDb->setAttribute(PDO::ATTR_EMULATE_PREPARES, false);
$pdoDb->setAttribute(PDO::ATTR_STRINGIFY_FETCHES, true);

$pdoDb->query('CREATE TABLE test_46292 (name VARCHAR(20) NOT NULL, group_name VARCHAR(20), val VARCHAR(1))');

$pdoDb->exec("INSERT INTO test_46292 VALUES ('myclass', 'alpha', '1')");
$pdoDb->exec("INSERT INTO test_46292 VALUES ('myclass2', 'beta', '2')");
$pdoDb->exec("INSERT INTO test_46292 VALUES ('myclass', 'alpha', '0')");
$pdoDb->exec("INSERT INTO test_46292 VALUES ('myclass3', 'beta', '0')");
$pdoDb->exec("INSERT INTO test_46292 VALUES ('myclass', 'alpha', '1')");
$pdoDb->exec("INSERT INTO test_46292 VALUES ('myclass2', 'beta', '2')");

$stmt = $pdoDb->prepare("SELECT * FROM test_46292");

var_dump($stmt->setFetchMode(PDO::FETCH_CLASS | PDO::FETCH_CLASSTYPE | PDO::FETCH_GROUP));
$stmt->execute();

var_dump($stmt->fetch());
var_dump($stmt->fetch());
var_dump($stmt->fetchAll());
?>
