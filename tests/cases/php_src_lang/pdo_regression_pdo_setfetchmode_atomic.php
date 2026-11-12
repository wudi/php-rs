<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/pdo_setfetchmode_atomic.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$pdo = PDOTest::factory();

class FetchClass
{
    public int $i;

    public function __construct(public string $marker)
    {
    }
}

$pdo->exec('CREATE TABLE pdo_setfetchmode_atomic (i INT)');
$pdo->exec('INSERT INTO pdo_setfetchmode_atomic (i) VALUES (1)');
$stmt = $pdo->query('SELECT i FROM pdo_setfetchmode_atomic');
$row = new stdClass;
$stmt->setFetchMode(PDO::FETCH_INTO, $row);
try {
    $stmt->setFetchMode(PDO::FETCH_CLASS);
} catch (Throwable $e) {
    echo "into error: ", $e::class, "\n";
}
$r = $stmt->fetch();

echo "into object preserved: ";
var_dump($r === $row);
echo "into value: ", $row->i, "\n";

$stmt = $pdo->query('SELECT i FROM pdo_setfetchmode_atomic');
$stmt->setFetchMode(PDO::FETCH_CLASS, FetchClass::class, ['kept']);
try {
    $stmt->setFetchMode(PDO::FETCH_CLASS);
} catch (Throwable $e) {
    echo "class error: ", $e::class, "\n";
}
$r = $stmt->fetch();

echo "class preserved: ", $r::class, "\n";
echo "constructor argument: ", $r->marker, "\n";
echo "class value: ", $r->i, "\n";
?>
