<?php
// requires: pdo pdo_sqlite
// Extracted from ext/pdo/tests/get_gc_bound_params.phpt.
require_once __DIR__ . '/../pdo/common_regression.inc';

class Tracked {
    public static array $collected = [];

    public function __construct(public string $name, public PDOStatement $stmt) {}

    public function __destruct() {
        self::$collected[] = $this->name;
    }
}

$db = PDOTest::factory();
$db->exec('CREATE TABLE get_gc_bound_params (a INT, b INT)');

$insert = $db->prepare('INSERT INTO get_gc_bound_params VALUES (?, ?)');
$param = new Tracked('param', $insert);
$insert->bindParam(1, $param, PDO::PARAM_INT);
$paramOption = null;
$insert->bindParam(2, $paramOption, PDO::PARAM_INT, 0, new Tracked('param driver option', $insert));

$select = $db->query('SELECT a, b FROM get_gc_bound_params');
$column = new Tracked('column', $select);
$select->bindColumn(1, $column, PDO::PARAM_INT);
$columnOption = null;
$select->bindColumn(2, $columnOption, PDO::PARAM_INT, 0, new Tracked('column driver option', $select));

unset($param, $paramOption, $column, $columnOption, $insert, $select, $db);
var_dump(Tracked::$collected);
gc_collect_cycles();
sort(Tracked::$collected);
var_dump(Tracked::$collected);
?>
