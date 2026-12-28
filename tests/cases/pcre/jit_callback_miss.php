<?php
function replaceText($pattern, $callback, $text, &$count) {
    return preg_replace_callback($pattern, $callback, $text, -1, $count, PREG_OFFSET_CAPTURE);
}
function accepted($pattern, $callback, $text) {
    if (preg_replace_callback($pattern, $callback, $text) !== null) {
        return true;
    }
    return false;
}
function storeFirst($pattern, $callback, $text) {
    if (null === ($result = preg_replace_callback($pattern, $callback, $text))) {
        return 'error';
    }
    return $result;
}
$calls = 0;
$callback = static function ($matches) use (&$calls) {
    ++$calls;
    return '[' . $matches[0][1] . ']';
};
$count = 123;
$alias =& $count;
$total = 0;
for ($i = 0; $i < 200; ++$i) {
    $out = replaceText('/X/u', $callback, $i % 5 ? 'abc' : 'aXb', $count);
    $total += strlen(storeFirst('/X/u', $callback, 'abc'));
    $total += strlen($out) + $alias + (int) accepted('/X/u', $callback, 'abc');
}
var_dump($total, $calls, $count);
var_dump(accepted('/X/u', $callback, "\xff"), storeFirst('/X/u', $callback, "\xff"));
var_dump(replaceText('/X/u', $callback, "\xff", $count), preg_last_error(), $alias);
var_dump(replaceText('/X/u', $callback, 'abc', $count), preg_last_error(), $alias);
try {
    replaceText('/X/u', static function () { throw new Exception('hit'); }, 'X', $count);
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
try {
    replaceText('/X/u', 42, 'abc', $count);
} catch (TypeError $e) {
    echo get_class($e), "\n";
}
class CountBox {
    public int $count = 55;
}
$box = new CountBox;
var_dump(replaceText('/X/u', $callback, 'abc', $box->count), $box->count);
