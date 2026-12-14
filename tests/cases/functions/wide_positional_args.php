<?php
// Place the first reference, coercion and default on both sides of 255.
function makeWideReceiver($width, $suffix, $body) {
    $params = [];
    for ($i = 0; $i < $width; ++$i) $params[] = '$p' . $i;
    $params[] = $suffix;
    return eval('return static function (' . implode(',', $params) . ') {' . $body . '};');
}
function wideTail(...$values) {
    return [count($values), $values[0], $values[count($values) - 1], func_num_args()];
}
foreach ([254, 255, 256, 257, 512] as $width) {
    $list = range(1, $width);
    $typed = makeWideReceiver($width, 'int $last = 73',
        'return [$p0, $last, func_num_args()];');
    $ref = makeWideReceiver($width, '&$last',
        '$last += $p0; return [$last, func_num_args()];');
    $refs = makeWideReceiver($width, '&...$tail',
        '$tail[0] += 10; $tail[1] += 20; return count($tail);');
    $args = [...$list, '42'];
    $copy = $args;
    var_dump($typed(...$list), $typed(...$args), $typed(...$list, last: '91'));
    var_dump($ref(...$args), $args[$width], $copy[$width]);
    $args[] = 30;
    var_dump($refs(...$args), array_slice($args, -2));
    $last = 99;
    $list[] =& $last;
    $first = array_slice($list, 0, 3);
    $rest = array_slice($list, 3);
    var_dump(wideTail(...$list), wideTail(...$first, ...$rest), $last);
}
