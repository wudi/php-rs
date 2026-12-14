<?php
function snapshot(...$values) {
    $copy = $values;
    $values[0] = 'changed';
    $args = func_get_args();
    $trace = debug_backtrace(0, 1)[0]['args'];
    return [$copy, $args, $trace, $values, func_num_args()];
}
function withPrefix($head, ...$tail) {
    $tail[] = 'added';
    return [$head, $tail, func_get_args()];
}
function aliasTail(&...$tail) {
    $tail[0] += 3;
    return [$tail, func_get_args()];
}
function integerTail(int ...$tail) {
    return [$tail, func_get_args(), debug_backtrace(0, 1)[0]['args']];
}
function suspendedTail(...$tail) {
    yield $tail;
    $tail[0] = 100;
    yield [$tail, func_get_args()];
}

$x = 7;
$list = [&$x, 'str', null, false, ['nested']];
var_dump(snapshot(), snapshot(...$list), $x);
var_dump(withPrefix(11, ...$list), aliasTail(...$list), $x);
var_dump(snapshot(...[1], ...[2, 3], ...['label' => 4]));
var_dump(integerTail(...['42', 5]), integerTail(...['9', 'label' => '11']));
try {
    integerTail(...[1, 2, []]);
} catch (TypeError $e) {
    echo explode(', called in ', $e->getMessage())[0], "\n";
}
try {
    integerTail(1, 2, other: 3, invalid: []);
} catch (TypeError $e) {
    echo explode(', called in ', $e->getMessage())[0], "\n";
}
foreach ([1, 8, 32, 255, 256, 513] as $width) {
    $input = range(1, $width);
    [$copy, $args, $trace, $edited, $n] = snapshot(...$input);
    var_dump($copy === $input, $args === $input, $trace === $input, $edited[0], $n);
}
$owner = new stdClass;
$weak = WeakReference::create($owner);
$generator = suspendedTail($owner, 2);
unset($owner);
var_dump($generator->current()[0] === $weak->get());
$generator->next();
var_dump($generator->current()[1][0] === $weak->get());
unset($generator);
var_dump($weak->get());
