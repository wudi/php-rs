<?php
class ReturnOwner {
    public function __construct(public string $name) {}
    public function __destruct() {
        echo $this->name, ' ', implode('>', array_column(debug_backtrace(2), 'function')), "\n";
    }
}
function makeRow($v) {
    $before = new ReturnOwner('before');
    $result = [new ReturnOwner('row'), $v];
    $after = new ReturnOwner('after');
    return $result;
}
function passRow(array $a): array { return $a; }
function passText(string $s): string { return $s; }
function aliasRow(&$a) { return $a; }
function throughFinally($v) {
    try { return $v; }
    finally { $v[0]++; echo 'finally ', $v[0], "\n"; }
}
function fromSymbols($v) { $n = 'v'; $$n[0]++; return $v; }
function transfer() {
    $value = [1];
    for ($i = 0; $i < 3; ++$i) {
        $copy = passRow($value);
        $copy[0] += $i;
        $other = aliasRow($value);
        ++$other[0];
        echo json_encode([$value, $copy, $other, throughFinally($value), fromSymbols($value)]), "\n";
        $s = passText(str_repeat('x', $i));
        echo "$s.\n";
    }
    $row = makeRow('used');
    echo $row[1], "\n";
    unset($row);
    makeRow('unused');
    echo "done\n";
}
transfer();
function fromLoop($v) { foreach ([$v] as $row) return $row; }
function fromEval($v) { $copy = eval('return $v;'); $copy[0]++; return [$v, $copy]; }
echo json_encode([fromLoop([1]), fromEval([2])]), "\n";
