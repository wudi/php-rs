<?php
function choose_branch($value, $unset, $link) {
    if ($link) $alias =& $value;
    if ($unset) unset($value);
    if (is_int($value)) return 'integer';
    if (!is_string($value)) return 'other';
    return $value === '' ? 'empty' : rtrim($value, '/');
}

function classify_pair($left, $right) {
    if ($left === $right) return 'same';
    if ($left < $right) return 'less';
    if ($left == $right) return 'equal';
    return 'greater';
}

class ReadField {
    public $path = "api/";
    public function read(): string { return $this->path; }
}
class OverrideField extends ReadField {
    public function read(): string {
        echo "override\n";
        return "changed/";
    }
}
function read_path($field) {
    $path = rtrim($field->read(), '/');
    return match ($path) {
        'api' => 1,
        'changed' => 2,
        default => 3,
    };
}

$field = new ReadField();
for ($i = 0; $i < 400; ++$i) {
    choose_branch($i % 2 ? $i : 'text/', false, false);
    classify_pair($i, $i + 1);
    read_path($field);
}

set_error_handler(static function ($code, $message) { echo "$message\n"; });
foreach ([false, true] as $link) {
    foreach ([0, 'a/', '', null, false, [], new stdClass()] as $value) {
        var_dump(choose_branch($value, false, $link));
    }
    var_dump(choose_branch(1, true, $link));
}
restore_error_handler();
set_error_handler(static function ($code, $message) { throw new Exception($message); });
try {
    choose_branch(42, true, true);
} catch (Exception $e) {
    echo "caught ", $e->getMessage(), "\n";
}
restore_error_handler();

foreach ([[1, 1], [2, 4], [3, 1], ['02', 2], [null, 0], [2.5, '3'], [NAN, NAN]] as [$a, $b]) {
    var_dump(classify_pair($a, $b));
}
var_dump(read_path(new OverrideField()), read_path($field));
$alias =& $field->path;
$alias = 'fresh/';
var_dump(read_path($field));
$alias = [];
try {
    read_path($field);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
$alias = 'api/';
var_dump(read_path($field));
