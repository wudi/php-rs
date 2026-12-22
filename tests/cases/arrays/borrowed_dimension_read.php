<?php
function probe_dimension($array, $key) {
    var_dump($array[$key] ?? 'missing', isset($array[$key]), empty($array[$key]));
}

$packed = [7, 8, null, false];
unset($packed[1]);
foreach ([0, '0', 1, 2, 3, -1] as $key) {
    probe_dimension($packed, $key);
}
$value = null;
$mixed = ['01' => 7, "a\0b" => &$value, 'zero' => '0'];
$alias =& $mixed;
probe_dimension($alias, '01');
probe_dimension($alias, '1');
probe_dimension($alias, "a\0b");
$value = new stdClass;
probe_dimension($alias, "a\0b");
probe_dimension($alias, 'zero');

function temporary_index() { return 'hit'; }
class DimensionReadTemporary {
    public function __construct(public string $name) {}
    public function __destruct() { echo 'drop ', $this->name, "\n"; }
}
function temporary_array() {
    return ['hit' => new DimensionReadTemporary('hit'),
            'other' => new DimensionReadTemporary('other')];
}
$selected = temporary_array()[temporary_index()];
echo 'selected ', $selected->name, "\n";
unset($selected);
var_dump(isset(temporary_array()[temporary_index()]));
var_dump(empty(temporary_array()['missing']));
var_dump(temporary_array()['missing'] ?? 'missing');

set_error_handler(function ($level, $message) {
    echo $level, ':', $message, "\n";
    return true;
});
var_dump($mixed['missing']);
var_dump($mixed[$undefinedKey] ?? 'missing');
var_dump(isset($mixed[$undefinedKey]));
restore_error_handler();

function hot_coalesce($container, $key) {
    return $container[$key] ?? 'missing';
}

function hot_list($container) {
    [$first] = $container;
    return $first;
}

$mixed = [7 => 'integer', -3 => 'negative', '07' => 'leading'];
for ($i = 0; $i < 100; ++$i) {
    $read = hot_coalesce($mixed, '7');
    $listed = hot_list(['array']);
}
var_dump($read, $listed);
var_dump(hot_coalesce($mixed, '-3'), hot_coalesce($mixed, '07'));
var_dump(hot_coalesce('abc', -1), hot_coalesce('abc', 50));
set_error_handler(function ($level, $message) {
    echo $level, ':', $message, "\n";
    return true;
});
var_dump(hot_list('abc'));
restore_error_handler();
