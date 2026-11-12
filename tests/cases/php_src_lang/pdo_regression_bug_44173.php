<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/bug_44173.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$db = PDOTest::factory();

$db->exec("CREATE TABLE test44173 (x int)");
$db->exec("INSERT INTO test44173 VALUES (1)");


// Bug entry [2] -- 1 is PDO::FETCH_LAZY
try {
    $stmt = $db->query("SELECT * FROM test44173", PDO::FETCH_LAZY, 0, []);
    var_dump($stmt);
} catch (\TypeError $e) {
    echo $e->getMessage(), \PHP_EOL;
}


// Bug entry [3]
try {
    $stmt = $db->query("SELECT * FROM test44173", 'abc');
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

// Bug entry [4]
try {
    $stmt = $db->query("SELECT * FROM test44173", PDO::FETCH_CLASS, 0, 0, 0);
    var_dump($stmt);
} catch (\ArgumentCountError $e) {
    echo $e->getMessage(), \PHP_EOL;
}


// Bug entry [5]
try {
    $stmt = $db->query("SELECT * FROM test44173", PDO::FETCH_INTO);
    var_dump($stmt);
} catch (\ArgumentCountError $e) {
    echo $e->getMessage(), \PHP_EOL;
}


// Bug entry [6]
try {
    $stmt = $db->query("SELECT * FROM test44173", PDO::FETCH_COLUMN);
    var_dump($stmt);
} catch (\ArgumentCountError $e) {
    echo $e->getMessage(), \PHP_EOL;
}


// Bug entry [7]
try {
    $stmt = $db->query("SELECT * FROM test44173", PDO::FETCH_CLASS);
    var_dump($stmt);
} catch (\ArgumentCountError $e) {
    echo $e->getMessage(), \PHP_EOL;
}


?>
