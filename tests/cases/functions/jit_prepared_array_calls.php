<?php
// Preserve pending argument ownership through late sends and constructor exits.
class PreparedRecord {
    public function __construct(public array $fields, public int $offset = 3) {
        if ($fields['n'] === -1) {
            throw new RuntimeException(static::class);
        }
        if ($fields['n'] === -2) {
            $this->offset = Fiber::suspend($this);
        }
    }
    public function read(array $args): int {
        static $calls = 0;
        return ++$calls + $args[0] + $this->offset;
    }
}
class PreparedSample extends PreparedRecord {}
class PreparedSource {
    public int $default = 4;
    public function run($n, $offset) {
        $record = new PreparedSample(['n' => $n, 'copy' => $n, 's' => 'ok']);
        return $record->read([$n, $offset]);
    }
    public function pick($target, $value) {
        return $target->accept($value ?? $this->default);
    }
    public function accept($value) { return $value; }
}
function fields($v, $key) {
    return [
        'a' => $v, 'b' => $v, 'c' => 3, 'd' => 4, 'e' => 5,
        'f' => 6, 'g' => 7, 'h' => 8, 'i' => 9, $key => 'last',
        'a' => 'replace', '10' => 'numeric', '01' => 'padded', 'append',
    ];
}
$source = new PreparedSource;
for ($i = 0; $i < 160; ++$i) {
    $result = $source->run($i, null);
    $picked = $source->pick($source, $i % 2 ? null : $i);
    $data = fields([$i], 'b');
}
var_dump($result, $picked, $data);
try { $source->run(-1, 0); } catch (RuntimeException $e) { echo $e->getMessage(), "\n"; }
$fiber = new Fiber(fn() => $source->run(-2, 0));
$live = $fiber->start();
var_dump($live->fields);
$fiber->resume(11);
var_dump($fiber->getReturn(), $live->offset);
$alias = &$source->default;
$alias = 99;
var_dump($source->pick($source, null));
unset($source->default);
var_dump($source->pick($source, 17));
try { $source->pick($source, null); } catch (Error $e) { echo $e->getMessage(), "\n"; }
function snapshot(&$v, $missing) {
    if ($missing) unset($missing);
    $row = [$v, $v, $missing];
    ++$v;
    return $row;
}
$value = 0;
set_error_handler(function ($severity, $message) { echo $message, "\n"; });
for ($i = 0; $i < 100; ++$i) $row = snapshot($value, $i === 99);
var_dump($value, $row);

function guardedRow($n, $last) {
    if ($last === null) unset($last);
    return ['first' => $n, 'last' => $last];
}
for ($i = 0; $i < 100; ++$i) $row = guardedRow($i, $i === 99 ? null : $i);
var_dump($row);
restore_error_handler();

class HookedSource extends PreparedSource {
    public int $default {
        get { echo "fallback\n"; return 81; }
    }
}
$hooked = new HookedSource;
var_dump($hooked->pick($source, 0), $hooked->pick($source, null));

class TextSource {
    public string $label = 'fallback';
    public function pick($target, $input) {
        return $target->accept($input ?? $this->label);
    }
}
$text = new TextSource;
for ($i = 0; $i < 100; ++$i) {
    $a = $text->pick($source, null);
    $b = $text->pick($source, "value-$i");
    $c = $text->pick($source, str_repeat('abc', 20));
}
var_dump($a, $b, $c, $text->pick($source, [$b]));
