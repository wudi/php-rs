--TEST--
Ev comparison follows declared slots and the last materialized native properties
--EXTENSIONS--
ev
--FILE--
<?php
foreach (['debug', 'cast', 'vars', 'json', 'serialize', 'export'] as $operation) {
    $left = new EvLoop(data: 'left');
    $right = new EvLoop(data: 'right');
    $before = $left == $right;
    ob_start();
    match ($operation) {
        'debug' => var_dump($left),
        'cast' => (array) $left,
        'vars' => get_object_vars($left),
        'json' => json_encode($left),
        'serialize' => serialize($left),
        'export' => var_export($left, true),
    };
    ob_end_clean();
    printf("%s %d -> %d\n", $operation, $before, $left == $right);
}

$left = new EvLoop(data: 'same');
$right = new EvLoop(data: 'same');
get_object_vars($left);
get_object_vars($right);
$left->__construct(data: 'new');
var_dump($left == $right);
get_object_vars($left);
var_dump($left == $right);

$left = new EvLoop(data: 'same');
$right = new EvLoop(data: 'same');
unset($left->data);
var_dump($left->data, $left == $right);
unset($right->data);
var_dump($left == $right);

$left = EvTimer::createStopped(3, 2, static function () {}, 'same');
$right = EvTimer::createStopped(3, 2, static function () {}, 'same');
$alias =& $left->data;
get_object_vars($left);
get_object_vars($right);
$alias = 'changed';
var_dump($left == $right);
$left->data = 'same';
var_dump($alias, $left->data, $left == $right);
get_object_vars($left);
var_dump($left == $right);
$left->feed(Ev::CUSTOM);
var_dump($left == $right);
get_object_vars($left);
var_dump($left == $right);
$left->clear();

$left = new EvLoop();
$right = new EvLoop();
$left->data = $left;
$right->data = $right;
var_dump($left == $right);
get_object_vars($left);
get_object_vars($right);
try {
    var_dump($left == $right);
} catch (Error $error) {
    echo $error->getMessage(), "\n";
}
$left->data = $right->data = null;
get_object_vars($left);
get_object_vars($right);
var_dump($left == $right);
?>
--EXPECT--
debug 1 -> 1
cast 1 -> 0
vars 1 -> 0
json 1 -> 0
serialize 1 -> 0
export 1 -> 0
bool(true)
bool(false)
string(4) "same"
bool(false)
bool(true)
bool(false)
string(7) "changed"
string(4) "same"
bool(false)
bool(true)
bool(true)
bool(false)
bool(true)
Nesting level too deep - recursive dependency?
bool(true)
