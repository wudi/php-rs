<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/pdo_fetch_lazy_as_not_default.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$db = PDOTest::factory();

$db->exec('CREATE TABLE pdo_fetch_lazy_as_default_changed(id int NOT NULL PRIMARY KEY, val1 VARCHAR(10), val2 VARCHAR(10), grp VARCHAR(10))');
// Firebird does not allow inserting multiple rows with INSERT INTO
$db->exec("INSERT INTO pdo_fetch_lazy_as_default_changed VALUES (1, 'A', 'alpha', 'Group1')");
$db->exec("INSERT INTO pdo_fetch_lazy_as_default_changed VALUES (2, 'B', 'beta', 'Group1')");
$db->exec("INSERT INTO pdo_fetch_lazy_as_default_changed VALUES (3, 'C', 'gamma', 'Group2')");
$db->exec("INSERT INTO pdo_fetch_lazy_as_default_changed VALUES (4, 'D', 'delta', 'Group2')");

function to_upper_with_log(string $str): string {
    echo __FUNCTION__, '(', var_export($str, true), ')', PHP_EOL;
    return strtoupper($str);
}

$pdoQuery = $db->prepare('SELECT val2, val1 FROM pdo_fetch_lazy_as_default_changed');
$pdoQuery->execute();

class Test {
    public $val1;
    public $val2;
}
$o = new Test();

$pdoQuery->setFetchMode(PDO::FETCH_INTO, $o);

var_dump($pdoQuery->fetch());
var_dump($pdoQuery->fetch(PDO::FETCH_LAZY));
var_dump($pdoQuery->fetch());

$another_obj = new stdClass();
var_dump($another_obj);

var_dump($pdoQuery->fetch(PDO::FETCH_LAZY));

?>
