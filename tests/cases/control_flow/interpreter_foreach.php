<?php
class TypedDestination {
    public int $number = 0;
    public int|DateTime $value = 0;
}
function put($target, $value) {
    $target->value = $value;
}
$target = new TypedDestination;
put($target, 1);
put($target, 2);
try {
    put($target, new stdClass);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

$number =& $target->number;
try {
    foreach ([1, 2, 'bad'] as $key => $number) echo "$key=$number\n";
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump($key, $target->number);
$values = [0, 1, 2, 3];
unset($values[1]);
foreach ($values as $key => $value) {
    $values[] = 10;
    echo "$key=$value\n";
}
foreach (['a' => 'abc', 2 => 'def'] as $key => $value) {
    foreach ($values as $inner) echo "$key/$inner ";
    echo strlen($value . '!'), "\n";
}
class CountElement {
    public function __destruct() { echo "drop\n"; }
}
$rows = [[new CountElement], []];
for ($i = 0; $i < 4; ++$i) echo count($rows[$i & 1]), "\n";
echo count([new CountElement]), "\n";
unset($rows);
echo "done\n";
