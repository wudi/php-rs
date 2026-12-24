<?php
class TailSource {
    public $field = 7;
    public $values = [4 => 'four', '04' => 'padded'];

    public function __get($key) {
        echo "read $key\n";
        throw new LogicException("missing $key");
    }
}

function firstArgument() {
    static $calls = 0;
    return ++$calls;
}

function sendTail($fn, $src, $array, $key) {
    return $fn(firstArgument(), $src->field, $src->values[$key], $array[$key], $key, 10);
}

$src = new TailSource;
$array = [4 => 'local', '04' => 'other'];
$read = static fn(...$args) => $args;
$change = static function ($id, &$field, &$element, &$local, $key, $last) {
    $field += $last;
    $element .= '!';
    $local .= '?';
    return [$id, $field, $element, $local, $key];
};

for ($i = 0; $i < 200; ++$i) {
    $result = sendTail($read, $src, $array, '4');
}
var_dump($result, sendTail($change, $src, $array, '04'));
var_dump(sendTail($read, $src, $array, '04'));
set_error_handler(static function ($level, $message) {
    throw new ErrorException($message);
});
try {
    sendTail($read, $src, [], 4);
} catch (ErrorException $e) {
    echo $e->getMessage(), "\n";
} finally {
    restore_error_handler();
}
unset($src->field);
try {
    sendTail($read, $src, $array, 4);
} catch (LogicException $e) {
    echo $e->getMessage(), "\n";
}
$src->field = 100;
var_dump(sendTail($read, $src, $array, 4));
