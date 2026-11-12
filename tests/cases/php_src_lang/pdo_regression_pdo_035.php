<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/pdo_035.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';
$db = PDOTest::factory();

const TABLE_NAME = 'test_pdo_35_pdo_row';
$db->exec('CREATE TABLE ' . TABLE_NAME .' (id int, name varchar(10))');
$db->exec('INSERT INTO ' . TABLE_NAME .' VALUES (23, \'0\')');

$stmt = $db->prepare('SELECT id, name FROM ' . TABLE_NAME);
$stmt->execute();
$result = $stmt->fetch(PDO::FETCH_LAZY);

var_dump($result);
var_dump(get_parent_class($result));

foreach ([0, "0", "id", "name", 1] as $offset) {
    echo 'Offset: ', var_export($offset), PHP_EOL;
    $offsetRef = &$offset;

    echo 'Dimension:', PHP_EOL;
    echo 'Isset:', PHP_EOL;
    var_dump(isset($result[$offset]));
    var_dump(isset($result[$offsetRef]));
    echo 'Empty:', PHP_EOL;
    var_dump(empty($result[$offset]));
    var_dump(empty($result[$offsetRef]));
    echo 'Null coalesce:', PHP_EOL;
    var_dump($result[$offset] ?? "default");
    var_dump($result[$offsetRef] ?? "default");
    echo 'Read:', PHP_EOL;
    var_dump($result[$offset]);
    var_dump($result[$offsetRef]);
    echo 'Property:', PHP_EOL;
    echo 'Isset:', PHP_EOL;
    var_dump(isset($result->{$offset}));
    var_dump(isset($result->{$offsetRef}));
    echo 'Empty:', PHP_EOL;
    var_dump(empty($result->{$offset}));
    var_dump(empty($result->{$offsetRef}));
    echo 'Null coalesce:', PHP_EOL;
    var_dump($result->{$offset} ?? "default");
    var_dump($result->{$offsetRef} ?? "default");
    echo 'Read:', PHP_EOL;
    var_dump($result->{$offset});
    var_dump($result->{$offsetRef});
}

echo 'Errors:', PHP_EOL;
try {
    $result[0] = 1;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
try {
    $result[] = 1;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
try {
    $refResult = &$result[0];
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
try {
    $refResult = &$result[];
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
try {
    unset($result[0]);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
try {
    $result->foo = 1;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
try {
    unset($result->foo);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

?>
