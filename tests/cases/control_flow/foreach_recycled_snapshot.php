<?php
class LoopToken {
    function __construct(public string $name) {}
    function __destruct() { echo "release $this->name\n"; }
}
function visitItems($input, $mode) {
    foreach ($input->items as $key => $item) {
        echo "$key=$item->name\n";
        $input->items = [];
        if ($mode === 'break') break;
        if ($mode === 'throw') throw new Exception('stop');
        if ($mode === 'return') return $item;
        foreach (['A', 'B'] as $letter) echo "$letter\n";
    }
    return null;
}
function visitTemporary($empty) {
    foreach ($empty ? [] : [new LoopToken('first'), new LoopToken('second')] as $token) {
        echo "visit $token->name\n";
        break;
    }
    echo "after loop\n";
}
foreach (['full', 'break', 'throw', 'return', 'full'] as $mode) {
    $input = (object)['items' => [3 => new LoopToken('x'), 'key' => new LoopToken('y')]];
    try {
        $seen = visitItems($input, $mode);
        var_dump($seen?->name, $input->items);
        unset($seen);
    } catch (Exception $e) { echo $e->getMessage(), "\n"; }
    visitTemporary(false);
    visitTemporary(true);
}
