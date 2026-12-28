<?php
// A saved closure and a rebound copy must keep the same captured owners.
function keepBound(Closure $f) { return $f; }
class CapturedToken {
    function __construct(public string $name) {}
    function __destruct() { echo "drop $this->name\n"; }
}
class Sender {
    function __construct(private string $prefix) {}
    function save($token, $row, $n) {
        return keepBound(function () use ($n, $row, $token) {
            return [$this->prefix, static::class, $n, $row[0], $token->name];
        });
    }
    function map($rows, $offset, $tag) {
        return array_map(static function ($n) use ($offset, $tag) {
            if ($n < 0) throw new DomainException("$tag:$offset");
            return $offset + $n;
        }, array_values($rows));
    }
    function zero() { return $this->prefix; }
    function one($n) { return $this->prefix . $n; }
    function extra($n) { return [$n, func_get_arg(1), static::class]; }
    function two($a, $b) {
        if ($b < 0) throw new RangeException($a);
        return [$a, $b, static::class];
    }
}
class ChildSender extends Sender {}

function sendFrames($obj, $n, $row) {
    $a = $obj->zero();
    $b = $obj->one($n);
    // The extra argument uses the general framed packet after the short calls.
    return [$obj->two($a, $n), $obj->two($b, $row[0]), $obj->extra($n, $row)];
}
$sender = new ChildSender('first');
$token = new CapturedToken('kept');
for ($i = 0; $i < 180; ++$i) {
    $row = [$i];
    $read = $sender->save($token, $row, $i + 1);
    $mapped = $sender->map($row, $i, 'map');
    $frames = sendFrames($sender, $i, $row);
}
$copy = $read->bindTo(new Sender('second'), Sender::class);
$row[0] = -1;
unset($token, $sender);
var_dump($read(), $copy(), $mapped, $frames);
unset($read);
echo "last copy\n";
unset($copy);
echo "released\n";

$sender = new ChildSender('again');
try { $sender->map([1, -1, 2], 8, 'failed'); }
catch (DomainException $e) { echo $e->getMessage(), "\n"; }
foreach ([[-1, 1], [2, -1], [3, 4]] as [$n, $last]) {
    try { var_dump(sendFrames($sender, $n, [$last])); }
    catch (RangeException $e) { echo $e->getMessage(), "\n"; }
}
