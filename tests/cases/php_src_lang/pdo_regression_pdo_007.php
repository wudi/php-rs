<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/pdo_007.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$db = PDOTest::factory();

$db->exec('CREATE TABLE test007(id CHAR(1) NOT NULL PRIMARY KEY, val VARCHAR(10))');
$db->exec("INSERT INTO test007 VALUES('A', 'A')");
$db->exec("INSERT INTO test007 VALUES('B', 'A')");
$db->exec("INSERT INTO test007 VALUES('C', 'C')");

$stmt = $db->prepare('SELECT id, val from test007');

$stmt->execute();
var_dump($stmt->fetchAll(PDO::FETCH_NUM|PDO::FETCH_UNIQUE));

$stmt->execute();
var_dump($stmt->fetchAll(PDO::FETCH_ASSOC|PDO::FETCH_UNIQUE));

?>
