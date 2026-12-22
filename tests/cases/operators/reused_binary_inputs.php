<?php
// Repeated comparisons use both the taken and fallthrough definitions of
// short-circuit results. Keep the left operand live across the right call.
function probe($value) {
    echo json_encode($value), ' ';
    return $value;
}
function mixedInputs($a, $b, $c) {
    $x = probe($a) === probe($b) || (probe($c) && probe($a) + probe($b) < 0);
    $y = probe($a) !== probe($b) && (probe($c) || probe($a) - probe($b) <= 0);
    $z = (probe($a) * probe($b)) <=> (probe($b) / probe($c));
    return [$x, $y, $z];
}
foreach ([[1, 1, 2], [-3, 1, -1], [3, 4, 0], [0, 0, 0], [2, 1, 1]] as $args) {
    try {
        var_dump(mixedInputs(...$args));
    } catch (DivisionByZeroError $e) {
        echo $e->getMessage(), "\n";
    }
}

// Array union and string bitwise operations produce new owners. Reusing
// the consumed inputs must leave the results and references intact.
function &borrowInput(&$value) { return $value; }
function combineInputs(&$a, &$b) {
    $left = borrowInput($a) + borrowInput($b);
    $right = borrowInput($b) + borrowInput($a);
    $x = ($a['s'] & $b['s']) | ($a['s'] ^ $b['s']);
    $y = ($a['s'] == $b['s']) || ($left != $right && isset($left['s'], $right['s']));
    return [$left, $right, bin2hex($x), $y];
}
$a = ['s' => 'abc', 'a' => 1];
$b = ['s' => 'XYZ', 'b' => 2];
$result = combineInputs($a, $b);
$a['s'] = 'changed';
var_dump($result, $a, $b);

// A loop condition can reuse the slot left by an earlier boolean branch.
class BinaryLoop {
    public int $limit = 2;
    function read($value) { return $value; }
    function countUp($value) {
        $i = 0;
        do {
            if ($this->read($value) === false) return -1;
            if ($this->read($value) !== $value) return -2;
            if ($this->read($value)) ++$i;
        } while ($i < $this->limit);
        return $i;
    }
}
$loop = new BinaryLoop;
foreach ([1, true, false, 'yes', 2.0, true] as $value) {
    var_dump($loop->countUp($value));
}
