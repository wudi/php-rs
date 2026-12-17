<?php
// The same return site sees an empty local, a shared array, an object
// requiring a destructor, and a referenced local whose writes must be visible.
class LocalRelease {
    public function __construct(private string $id, private bool $fail = false) {}
    public function __destruct() {
        echo 'drop ', $this->id, ' ', implode('>', array_column(debug_backtrace(2), 'function')), "\n";
        if ($this->fail) throw new RuntimeException('drop failed');
    }
}
function returnLocalValue($i) {
    if ($i === 4) throw new RuntimeException('no value');
    return ['i' => $i];
}
function localTransitions() {
    foreach (range(0, 6) as $i) {
        if ($i === 1) $copy = $dst;
        if ($i === 2 || $i === 3) $dst = new LocalRelease("old$i", $i === 3);
        if ($i === 5) $alias =& $dst;
        try {
            $dst = returnLocalValue($i);
        } catch (Throwable $e) {
            echo $e->getMessage(), "\n";
        } finally {
            echo json_encode([$dst, $copy ?? null, $alias ?? null]), "\n";
        }
    }
    $other = $dst = returnLocalValue(7);
    $other['i'] = 8;
    echo json_encode([$dst, $alias, $other]), "\n";
}
localTransitions();
