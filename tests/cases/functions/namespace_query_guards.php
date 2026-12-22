<?php
declare(strict_types=1);
namespace QueryGuards;

function check($values, $key) {
    return [is_array($values), is_string($key), strlen($key), count($values),
            array_key_exists($key, $values), key_exists($key, $values)];
}
function replaceQuery() {
    function is_array(&$value) { $value = 'changed'; return 'local'; }
}
foreach ([['k' => null], [], [2 => 'v']] as $values) {
    echo json_encode(check($values, 'k')), "\n";
    echo json_encode(check($values, '2')), "\n";
}
replaceQuery();
$values = ['k' => 1];
echo json_encode(check($values, 'k')), "\n";
echo is_array($values), ' ', $values, "\n";
function referenced(&$value) {
    return [is_string($value), strlen($value), strlen(string: $value), strlen(...[$value])];
}
$text = 'foo';
echo json_encode(referenced($text)), "\n";
try {
    check([], 3);
} catch (\TypeError $error) {
    echo $error->getMessage(), ' at ', $error->getLine(), "\n";
}
class Observed implements \Countable {
    public function count(): int { echo "callback\n"; return 2; }
}
function sizeOfValue($value) { return count($value); }
echo sizeOfValue([]), "\n";
echo sizeOfValue(new Observed), "\n";
set_error_handler(function ($level, $message, $file, $line) {
    echo $message, ' at ', $line, "\n";
});
foreach (['a', 'b'] as $arg) {
    if ($arg === 'b') unset($arg);
    var_dump(is_string($arg));
}
restore_error_handler();
