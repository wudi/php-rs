<?php
$sum = 0;
for ($i = 0; $i < 2049; ++$i) {
    if (($i & 1) === 0) {
        $sum += 2;
    } elseif ($i < 1024) {
        ++$sum;
    }
}
var_dump($sum);

$items = ['present' => null, 'ready' => true];
foreach (['present', 'ready', 'missing'] as $key) {
    if (array_key_exists($key, $items)) echo "exists $key\n";
    if (isset($items[$key])) echo "isset $key\n";
    if ($key !== 'missing') echo "checked $key\n";
}

class BranchTemporary {
    public function __construct(private string $name) {}
    public function __destruct() { echo $this->name, "\n"; }
}
$kept = new BranchTemporary('kept');
if ($kept === new BranchTemporary('temporary')) {
    echo "same\n";
} else {
    echo "different\n";
}
unset($kept);

set_error_handler(function ($level, $message) {
    throw new Exception($message);
});
try {
    if ($undefined === 0) echo "unreachable\n";
} catch (Exception $error) {
    echo $error->getMessage(), "\n";
}
restore_error_handler();

$x = '01';
var_dump(($x == 1) || false, ($x === '01') && true);
