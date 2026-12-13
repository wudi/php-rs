<?php
class OperandWitness {
    public function __construct(public string $id) {}
    public function __toString(): string {
        if ($this->id === 'X') throw new Exception('conversion');
        return $this->id;
    }
    public function __destruct() {
        $GLOBALS['events'][] = $this->id;
    }
}
function witness($id) { return new OperandWitness($id); }
function binaryOrder($left, $right) {
    $a = witness('a') . (witness('b') . witness('c'));
    $b = witness('d') === witness('e');
    $c = witness('f') == witness('g');
    $d = witness('h') <=> witness('i');
    $e = witness('j') < witness('k');
    $f = witness($left) . witness($right);
    return [$a, $b, $c, $d, $e, $f];
}
for ($i = 0; $i < 100; ++$i) {
    $events = [];
    $out = binaryOrder('l', 'm');
}
var_dump($out, implode('', $events));
foreach ([['X', 'r'], ['l', 'X']] as [$left, $right]) {
    $events = [];
    try { binaryOrder($left, $right); }
    catch (Exception $e) { echo $e->getMessage(), ' ', implode('', $events), "\n"; }
}
$events = [];
try { $sum = witness('p') + witness('q'); }
catch (TypeError $e) { echo implode('', $events), "\n"; }
