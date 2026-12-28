<?php
declare(strict_types=1);

class ResultSource {
    public int $calls = 0;
    public function read($value) {
        ++$this->calls;
        if ($value === false) throw new RuntimeException("failed");
        return $value;
    }
}
class FramedSource extends ResultSource {
    public function read($value) {
        static $visits = 0;
        ++$visits;
        ++$this->calls;
        return $value;
    }
}
class OldValue {
    public function __destruct() {
        echo "drop\n";
        throw new RuntimeException("retired");
    }
}
function transfer($source, $input, $old, &$output, $bind) {
    $value = $old;
    unset($old);
    if ($bind) $value =& $output;
    try {
        $value = $source->read($input);
    } catch (RuntimeException $e) {
        echo $e->getMessage(), ' ';
    }
    return $value;
}
function transform($input, &$output, $bind) {
    if ($bind) $text =& $output;
    $text = rtrim(strtolower($input), '/');
    $parts = explode('-', $text);
    return $parts;
}

$a = new ResultSource;
$b = new FramedSource;
$output = null;
for ($i = 0; $i < 240; ++$i) {
    $source = $i % 2 ? $a : $b;
    $r = transfer($source, [$i], 'old', $output, false);
    $s = transform("FIRST-$i/", $output, false);
}
var_dump($r, $s, $a->calls, $b->calls);
var_dump(transfer($a, 'after', new OldValue, $output, false));
var_dump(transfer($a, false, 'kept', $output, false));
var_dump(transfer($b, 'bound', null, $output, true), $output);
var_dump(transform('HELLO-WORLD/', $output, true), $output);
$file = fopen('php://memory', 'w+');
var_dump(transfer($a, $file, null, $output, false) === $file);
fclose($file);
var_dump($a->calls, $b->calls);
