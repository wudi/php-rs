<?php
class ReplacementRule {
    public function __construct(private string $text) {}
    public function __toString(): string {
        global $target;
        echo "convert $this->text\n";
        if ($this->text === 'throw') {
            throw new Exception('stop');
        }
        if ($this->text === 'pause') {
            Fiber::suspend();
            return 'a';
        }
        $target = 'new';
        return $this->text;
    }
}

foreach (['str_replace', 'str_ireplace'] as $fn) {
    $late = new ReplacementRule('throw');
    var_dump($fn([$late], ['x'], '', $n), $n);
    var_dump($fn(['a', $late], ['', $late], 'a', $n), $n);
    var_dump($fn(['', 'a'], [new ReplacementRule('-'), 'x'], 'aA', $n), $n);

    $target = 'old';
    $search = [2 => new ReplacementRule('a'), 'next' => 'b'];
    $replace = ['first' => 'b', 9 => &$target];
    var_dump($fn($search, $replace, ['x' => 'ab', 4 => 'AB'], $n), $n);
    try {
        $fn(['a', 'b', $late], ['x', 'y'], ['ab', 'ba'], $n);
    } catch (Exception $e) {
        var_dump($e->getMessage(), $n);
    }

    $term = 'x';
    $search = [new ReplacementRule('pause'), &$term];
    $fiber = new Fiber(function () use ($fn, $search, $replace) {
        var_dump($fn($search, $replace, 'abB', $n), $n);
    });
    $fiber->start();
    $term = 'b';
    $target = 'y';
    $fiber->resume();

    $s = str_repeat('untouched', 2);
    $terms = array_fill(0, 8, "x\0");
    $r = $fn($terms, array_fill(0, 8, 'ok'), $s, $n);
    debug_zval_dump($s, $r, $n);
    var_dump($fn($terms, [new ReplacementRule('miss')], $s, $n), $n);
}
var_dump(str_replace(subject: "x\0", search: ["x\0", 'a', 'b', 'c', 'd', 'e', 'f', 'g'],
    replace: ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h'], count: $n), $n);
foreach (['', 'x'] as $value) {
    debug_zval_dump(str_replace('ab', $value, 'ab'), str_ireplace('AB', $value, 'ab'));
}
