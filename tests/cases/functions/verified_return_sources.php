<?php
class ResultItem {
    public function __construct(public string $name) {}
    public function __destruct() { echo "release $this->name\n"; }
}
function fromTemporary($name): ResultItem { return new ResultItem($name); }
function fromLocal($name): ResultItem { $item = new ResultItem($name); return $item; }
function fromLiteral(): string { return 'literal'; }
function fromArray($name): array { return [new ResultItem($name)]; }
function asInteger($value): int { return $value; }
function withCleanup($n): array {
    $value = [$n];
    try {
        return $value;
    } finally {
        $value[0] = -1;
        echo "finally\n";
    }
}
function receiveValues(int $a, int $b = 5, string $c = 'text'): int {
    return $a + $b + strlen($c);
}
function &returnLink(&$value): int { return $value; }
function &sharedResult(): int {
    static $value = 7;
    return $value;
}
function incrementResult(int &$value): void { ++$value; }
function forwardResult(int $n): int { return asInteger($n); }
function exerciseReturns() {
    for ($i = 0; $i < 4; ++$i) {
        $result = fromTemporary("a$i");
        $result = fromLocal("b$i");
        echo $result->name, ' ', fromLiteral(), "\n";
        unset($result);
        fromArray("array$i");
        var_dump(asInteger("88"), forwardResult($i), withCleanup($i));
        $x = 6;
        $ref =& returnLink($x);
        $ref = $i;
        incrementResult(sharedResult());
        var_dump(sharedResult());
        var_dump($x, receiveValues(3), receiveValues(3, '2'), receiveValues(3, c: 'xx'));
        try {
            receiveValues(1, 2, []);
        } catch (TypeError $e) {
            echo $e->getMessage(), "\n";
        }
        try {
            asInteger([]);
        } catch (TypeError $e) {
            echo $e->getMessage(), "\n";
        }
    }
}
exerciseReturns();

function rawResult($v) { return $v; }
function checkedResult($v): int { return rawResult($v); }
function relayResult($v): int { return checkedResult($v); }
function nestedResult($v) { return relayResult($v); }
function valueFromReference(&$v) { return returnLink($v); }
function relayItem($name): ResultItem { return fromTemporary($name); }
function nestedItem($name): ResultItem { return relayItem($name); }
foreach ([12, '23', [], 45] as $input) {
    try {
        var_dump(nestedResult($input));
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}
$source = 42;
$copy = valueFromReference($source);
++$source;
var_dump($copy, $source);
nestedItem('discard');
$item = nestedItem('keep');
echo $item->name, "\n";
unset($item);
