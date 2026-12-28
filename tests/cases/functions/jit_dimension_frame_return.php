<?php
class DimensionReader {
    public function existing(array $row, $key) {
        return array_key_exists($key, $row) ? $row[$key] : 'absent';
    }

    public function defined(array $row, $key) {
        return isset($row[$key]) ? $row[$key] : 'unset';
    }

    public function fetch(array $row, $key) {
        return [$row[$key] ?? 'fallback', $row[$key]];
    }

    public function pair(array $row, $key) {
        return [$this->existing($row, $key), $this->defined($row, $key)];
    }
}

class Lifetime {
    public function __construct(private string $name) {}
    public static bool $report = false;
    public function __destruct() {
        if (self::$report) echo $this->name, "\n";
    }
}

function readWithExtras($reader, $row, $key) {
    $local = new Lifetime('local');
    return $reader->pair($row, $key);
}

$reader = new DimensionReader;
$ref = 'first';
$row = ['long string key' => &$ref, '07' => false, 7 => null, -2 => 42, '-0' => 'text', 1 => 'one'];
for ($i = 0; $i < 200; ++$i) {
    $fetched = $reader->fetch($row, 'long string key');
    $result = readWithExtras($reader, $row, 'long string key', new Lifetime('extra'));
}
$ref = null;
var_dump($result, $fetched, $reader->pair($row, 'long string key'));
set_error_handler(function ($level, $message) {
    echo $message, "\n";
    return true;
});
var_dump($reader->fetch($row, 'missing'));
restore_error_handler();
foreach (['07', '7', 7, '-2', '-0', 'missing', true] as $key) {
    var_dump($reader->pair($row, $key));
}
Lifetime::$report = true;
$ref = new Lifetime('returned');
$result = readWithExtras($reader, $row, 'long string key', new Lifetime('extra'));
unset($ref, $row);
var_dump($result[0] === $result[1]);
unset($result);
echo "done\n";
