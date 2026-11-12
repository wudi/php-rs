<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/bug_79106_collision.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$db = PDOTest::factory();

$stmt = $db->query('SELECT 11111 as "1", 22222 as "2"');
var_dump($stmt->fetchAll());
?>
