<?php
declare(strict_types=1);

class KeyIndex {
    public array $keys = ['one' => '01', 'two' => '2', 'null' => null, 'bad' => 'lost'];
    public array $data = ['01' => 'leading', 2 => 'integer', '' => 'empty'];

    public function find($key): mixed {
        if (!isset($this->keys[$key])) return 'missing';
        $key = $this->keys[$key];
        return $this->data[$key];
    }

    public function read($key): mixed {
        if (!array_key_exists($key, $this->keys)) return 'missing';
        $key = $this->keys[$key];
        return $this->data[$key];
    }
}

$index = new KeyIndex;
for ($i = 0; $i < 160; ++$i) {
    $found = [$index->find('one'), $index->read('two')];
}
var_dump($found, $index->find('null'), $index->read('null'));
$key = 2;
$value = 'old';
$index->keys['one'] =& $key;
$index->data[2] =& $value;
$copy = $index->find('one');
$value = 'new';
var_dump($copy, $index->find('one'));
$key = '01';
var_dump($index->find('one'));

// A miss must resume at the second offset. Reenter the same method while
// changing both tables, then verify the next invocation sees those changes.
set_error_handler(function ($level, $message) use ($index) {
    echo $message, "\n";
    $index->keys['bad'] = 'other';
    $index->data['other'] = 'restored';
    var_dump($index->find('bad'));
    return true;
});
var_dump($index->find('bad'));
restore_error_handler();
var_dump($index->find('bad'));

$index->keys = ['x' => 'y', 'y' => 'shared'];
$index->data = $index->keys;
var_dump($index->find('x'));
$index->data['y'] = 'separated';
var_dump($index->find('x'), $index->keys['y']);
