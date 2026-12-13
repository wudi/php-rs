<?php
class AssignmentWitness {
    public function __construct(private $id) {}
    public function __destruct() { echo "drop ", $this->id, "\n"; }
}
function assignmentPair($x) {
    return [($local = $x), $local];
}
function assignmentFromRow($rows, $n) {
    $total = 0;
    for ($i = 0; $i < $n; ++$i) {
        if (($v = $rows[$i & 1]) !== null) {
            $total += count($v) + sizeof($rows[$i & 1]);
        }
    }
    $copy = ($v = $rows[0]);
    $copy[] = 9;
    return [$total, $v, $copy, $rows];
}
function assignString($n) {
    $s = 'initial';
    for ($i = 0; $i < $n; ++$i) {
        $len = strlen($s = 'v' . $i);
    }
    return [$s, $len];
}
function assignAlias(&$slot, $values) {
    return [($slot = $values[0]), $slot];
}
function countTemporary($watched) {
    return count($watched ? [new AssignmentWitness('count')] : [1, 2]);
}
function replaceOwner($watched, $row) {
    $value = $watched ? [new AssignmentWitness('replace')] : [];
    $result = ($value = $row[0]);
    echo $watched ? "replaced\n" : "";
    return [$value, $result];
}
function &assignmentReference(&$arg) { return $arg; }
function readAssignmentReference(&$arg) {
    $copy = ($dst = assignmentReference($arg));
    ++$copy;
    return [$arg, $dst, $copy];
}
$rows = [[1, 2], [3, 4, 5]];
for ($i = 0; $i < 80; ++$i) {
    assignmentPair($i);
    assignmentFromRow($rows, 8);
    assignString(8);
    assignAlias($slot, $rows);
    countTemporary(false);
    replaceOwner(false, $rows);
    $v = 3;
    readAssignmentReference($v);
}
foreach ([null, false, 3, 4.5, 'string', [1], new stdClass] as $input) {
    [$a, $b] = assignmentPair($input);
    var_dump($a === $input, $b === $input);
}
var_dump(assignmentFromRow($rows, 101), assignString(105), assignAlias($slot, [[6]]), $slot);
var_dump(countTemporary(true), replaceOwner(true, $rows), readAssignmentReference($v));
