<?php
function buildRows($tag, &$ref, $rest) {
    $packed = [$tag, [$tag . 'x', &$ref], ...$rest];
    $sparse = [0 => $tag, 3 => &$ref, 7 => $packed];
    $mixed = [$tag . 'a' => [$packed, $sparse], ...$rest, $tag . 'b' => $ref];
    $copy = $mixed;
    $copy[$tag . 'a'][0][1][1]++;
    unset($copy[$tag . 'a'][1][3]);
    $copy[$tag . 'a'][1][] = $tag . '!';
    return [$mixed, $copy, $ref];
}

function walkRows($it) {
    $seen = [];
    foreach ($it as $key => $value) {
        $seen[] = [$key, $value];
        if ($key === 0 || $key === 'first') unset($it[$key]);
    }
    return [$seen, $it->key(), $it->valid()];
}

$ref = 1;
for ($i = 0; $i < 200; ++$i) $rows = buildRows("t$i", $ref, [9, 'key' => 10]);
echo json_encode($rows), "\n";
foreach ([[1, 2, &$ref, 4, 5], ['first' => 1, 2, 'mid' => &$ref, 4, 'last' => 5]] as $source) {
    unset($source[array_keys($source)[1]]);
    $view = new ArrayObject($source);
    foreach ([new ArrayIterator($source), $view->getIterator()] as $it) {
        echo json_encode(walkRows($it)), "\n";
        ++$ref;
        foreach ($it as $value) echo $value, ' ';
        echo "\n";
    }
}

class LiteralOwner {
    public function __construct(private string $tag) {}
    public function __destruct() { echo "drop ", $this->tag, "\n"; }
}
function partialRows($throw) {
    $first = [new LiteralOwner('saved')];
    $second = [new LiteralOwner('outer'), [new LiteralOwner('inner')],
        ...($throw ? throw new RuntimeException('spread') : ['ok'])];
    echo count($first), count($second), "\n";
}
foreach ([false, true, false] as $throw) {
    try { partialRows($throw); }
    catch (Throwable $e) { echo $e->getMessage(), "\n"; }
}

function failElement() { throw new RuntimeException('element'); }
function caughtRows() {
    $local = new LiteralOwner('local');
    try {
        $row = [new LiteralOwner('parent'), [new LiteralOwner('child'), failElement()]];
    } catch (RuntimeException $e) {
        echo "caught ", $e->getMessage(), "\n";
    }
    try {
        $row = [new LiteralOwner('before finally'), ...0];
    } finally {
        echo "finally\n";
    }
}
try { caughtRows(); } catch (Error $e) { echo $e->getMessage(), "\n"; }

function firstKey() {
    try {
        $row = [$missing => new LiteralOwner('first key')];
    } catch (RuntimeException $e) {
        echo $e->getMessage(), "\n";
    }
}
set_error_handler(static function ($level, $message) { throw new RuntimeException($message); });
firstKey();
restore_error_handler();
