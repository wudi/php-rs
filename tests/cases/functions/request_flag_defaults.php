<?php
function escaped($text) {
    return [
        htmlspecialchars($text),
        htmlspecialchars($text, double_encode: false),
        htmlentities($text, encoding: 'UTF-8'),
        htmlspecialchars($text, ENT_NOQUOTES | ENT_SUBSTITUTE),
        htmlspecialchars_decode('&quot;&#039;&amp;'),
    ];
}

$text = "'\"&amp;\xff";
for ($i = 0; $i < 100; ++$i) {
    $before = escaped($text);
}
var_dump($before);
function localFlags($flags = LATE_FLAGS | ENT_SUBSTITUTE) {
    return $flags;
}
try {
    localFlags();
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
define('LATE_FLAGS', ENT_QUOTES);
var_dump(localFlags(), localFlags(0), escaped($text) === $before);
foreach (['htmlspecialchars', 'htmlentities', 'htmlspecialchars_decode'] as $fn) {
    $param = (new ReflectionFunction($fn))->getParameters()[1];
    var_dump($param->getDefaultValue(), $fn("'&quot;"));
}
for ($i = 0; $i < 3; ++$i) {
    $items = ['20', '3', '01'];
    sort($items);
    var_dump($items, array_unique([1, '1', '01']), array_keys([null, true, false]));
}
