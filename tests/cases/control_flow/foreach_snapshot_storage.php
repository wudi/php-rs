<?php
class SnapshotValue {
    function __construct(public string $label) {}
    function __destruct() { echo "drop $this->label\n"; }
}

function walkRows($rows) {
    for ($round = 0; $round < 3; ++$round) {
        foreach ($rows as $key => $row) {
            foreach ($row as $index => $value) {
                echo "$round/$key/$index=", $value instanceof SnapshotValue ? $value->label : $value, "\n";
                if ($round === 0) {
                    unset($rows[$key][$index]);
                    $rows[$key][] = $index;
                }
                if ($round === 1) break;
            }
        }
    }
}
$rows = ['first' => [1, 2, 3], 'empty' => [], 8 => ['x' => new SnapshotValue('x'), 'y' => 4]];
unset($rows['first'][1]);
walkRows($rows);
unset($rows);

$rows = [[1], [2], [3]];
foreach ($rows as $key => $key) echo "$key ";
echo "\n";
$key =& $alias;
foreach ($rows as $key => $row) echo "$alias=$row[0] ";
echo "\n";
unset($key);
$row =& $alias;
foreach ($rows as $key => $row) echo "$key=$alias[0] ";
echo "\n";
unset($row);
foreach ($rows as &$row) $row[] = 5;
unset($row);
foreach ($rows as $row) $row[0] = -1;
var_dump($rows);
foreach ([1, 2, 3] as $round) {
    $rows = [new SnapshotValue("a$round"), new SnapshotValue("b$round")];
    try {
        foreach ($rows as $key => $row) {
            unset($rows);
            if ($round === 1) break;
            if ($round === 2) throw new Exception('stop');
        }
    } catch (Exception $e) { echo $e->getMessage(), "\n"; }
    echo "round $round\n";
    unset($row);
}
