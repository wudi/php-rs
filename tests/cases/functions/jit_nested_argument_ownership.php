<?php
class Packet {
    public function __construct(public int $id) {
        if ($id === -1) {
            echo debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS, 2)[1]['function'], "\n";
        }
        if ($id === -2) {
            throw new Exception("failed");
        }
    }
}
class Sink {
    public function accept(string $prefix, Packet $packet, int $extra = 4) {
        return $prefix . ($packet->id + $extra);
    }
}
class AlternateSink extends Sink {
    public function accept(string $prefix, Packet $packet, int $extra = 4) {
        return $prefix . ($packet->id - $extra);
    }
}
function deliver($sink, $id) {
    return $sink->accept("item", new Packet($id));
}
function combine($first, $second, $result, $later, $last) {
    return [$first, $second, $result, $later, $last];
}
function grouped($a, $change, $last) {
    return combine($a, 2, $change($a), $a, $last);
}
function prepend($name, $value, $data) {
    return [$name => [$value]] + $data;
}
$sink = new Sink;
$change = function (&$a) { return $a++; };
$shared = 10;
$data = ['k' => [8], 2 => 'two', 'ref' => &$shared, 5 => 'gone', 7 => null];
unset($data[5]);
for ($i = 0; $i < 200; ++$i) {
    $delivered = deliver($sink, $i);
    $args = grouped($i, $change, $i);
    $merged = prepend('k', $i, $data);
}
var_dump($delivered, $args, deliver($sink, -1));
try {
    deliver($sink, -2);
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
var_dump(deliver(new AlternateSink, 5), deliver($sink, 3));
$merged['ref']++;
$merged[] = 'last';
var_dump($merged, $shared, $data['k'], prepend(2, 20, $data));
