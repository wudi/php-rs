<?php
class FieldSet {
    public array $fields = [1 => null, '01' => 4, "a\0b" => 7];

    function inspect($key) {
        $present = array_key_exists($key, $this->fields);
        $missing = !array_key_exists($key, $this->fields);
        $value = $this->fields[$key] ?? 'fallback';
        return [$present, $missing, $value];
    }

    function sum($keys) {
        $sum = 0;
        foreach ($keys as $key) {
            if (array_key_exists($key, $this->fields) && isset($this->fields[$key])) {
                $sum += $this->fields[$key];
            }
        }
        return $sum;
    }
}

$set = new FieldSet();
$keys = ['1', '01', "a\0b", 'absent'];
for ($i = 0; $i < 200; ++$i) {
    $set->inspect($keys[$i % 4]);
    $set->sum($keys);
}
foreach ($keys as $key) var_dump($set->inspect($key));
$snapshot = $set->fields;
$alias =& $set->fields;
$alias['01'] = 12;
var_dump($set->sum($keys), $snapshot['01']);
$alias = [];
var_dump($set->inspect('1'));

// An unsupported key must reach diagnostics without retaining a property borrow.
$set = new FieldSet();
set_error_handler(function ($level, $message) use ($set) {
    echo $message, "\n";
    $set->fields = ['changed' => 8];
    throw new RuntimeException('changed');
});
try {
    $set->inspect(null);
} catch (RuntimeException $e) {
    var_dump($set->inspect($e->getMessage()));
}
restore_error_handler();

class ReadingFields extends FieldSet {
    public int $reads = 0;
    public array $fields = ['value' => 9] {
        get {
            ++$this->reads;
            return $this->fields;
        }
    }
}
$hooked = new ReadingFields();
var_dump($hooked->inspect('value'), $hooked->reads);
