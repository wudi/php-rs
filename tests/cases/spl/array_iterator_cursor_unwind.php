<?php
class CursorMarker {
    public function __construct(private string $name) {}
    public function __destruct() { echo "destruct:", $this->name, "\n"; }
}

function cursor_state(string $where, ArrayIterator $it, ArrayObject $owner): void {
    echo $where, ':', json_encode([
        $it->valid(), $it->key(), $it->current() instanceof CursorMarker
            ? 'marker' : $it->current(),
        array_keys($owner->getArrayCopy()),
    ]), "\n";
}

$owner = new ArrayObject([
    'a' => new CursorMarker('a'),
    'b' => 20,
    'c' => 30,
]);
$it = $owner->getIterator();
try {
    try {
        foreach ($it as $key => $value) {
            echo "body:", $key, "\n";
            if ($key === 'b') {
                unset($owner['a']);
                throw new RuntimeException('stop');
            }
        }
    } finally {
        cursor_state('finally', $it, $owner);
    }
} catch (RuntimeException $e) {
    echo "caught:", $e::class, " ", $e->getMessage(), " ", $e->getFile(), ":", $e->getLine(), "\n";
    cursor_state('catch', $it, $owner);
    $it->next();
    cursor_state('after-next', $it, $owner);
}
