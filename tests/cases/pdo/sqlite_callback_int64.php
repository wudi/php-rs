<?php
// requires: pdo_sqlite

$db = new Pdo\Sqlite('sqlite::memory:');
$db->createFunction('pass_int', static fn (int $value): int => $value, 1);
$db->createAggregate(
    'collect_ints',
    static fn ($context, int $row, int $value): string =>
        ($context === null ? '' : "$context,") . "$row=$value",
    static fn ($context): ?string => $context,
    1
);

$db->exec('CREATE TABLE readings (value INTEGER)');
$insert = $db->prepare('INSERT INTO readings VALUES (:value)');
$select = $db->prepare('SELECT pass_int(:value)');
foreach ([10, 2147483648, -2147483649, PHP_INT_MIN, PHP_INT_MAX] as $value) {
    $select->bindValue(':value', $value, PDO::PARAM_INT);
    $select->execute();
    var_dump($select->fetchColumn() === $value);
    $select->closeCursor();

    $insert->bindValue(':value', $value, PDO::PARAM_INT);
    $insert->execute();
}
var_dump($db->query('SELECT collect_ints(value) FROM readings')->fetchColumn());
