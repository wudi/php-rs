<?php
declare(strict_types=1);

class SendTarget {
    public function __construct(public string $prefix) {}
    public function combine(string $key, string $value): string {
        return $this->prefix . $key . $value;
    }
}
class ReverseTarget extends SendTarget {
    public function combine(string $key, string $value): string {
        return $this->prefix . $value . $key;
    }
}
class ThrowTarget extends SendTarget {
    public function combine(string $key, string $value): string {
        throw new LogicException($this->prefix . $key . $value);
    }
}
function forwardPair($target, $key, $value): string {
    return $target->combine($key, $value);
}
function framedPair($target, $key, $value): string {
    static $calls = 0;
    ++$calls;
    return forwardPair($target, $key, $value);
}
function typedResult($row, $direct): object {
    if ($direct) return $row[0];
    $local = $row[1];
    return $local;
}
function relayResult($row, $direct): object {
    return typedResult($row, $direct);
}
function fromClosure($callback, $value): string {
    return $callback($value);
}

$left = new SendTarget('left/');
$right = new ReverseTarget('right/');
$dynamic = str_repeat('ab', 9);
$callback = static fn ($x): string => '[' . $x . ']';
$first = new stdClass;
$last = new stdClass;
$weak = WeakReference::create($first);
$row = [$first, $last];
for ($i = 0; $i < 240; ++$i) {
    $target = $i < 180 || $i % 2 ? $left : $right;
    $pair = framedPair($target, $dynamic, (string)$i);
    $text = fromClosure($callback, $pair);
    $object = relayResult($row, (bool)($i % 2));
    if ($object !== ($i % 2 ? $first : $last)) echo "wrong owner\n";
}
var_dump($text, framedPair($right, 'key', 'value'));
unset($row, $first);
var_dump($weak->get() === $object);
unset($object);
gc_collect_cycles();
var_dump($weak->get());

// Change the receiver and force side exits after the native sites are hot.
try { framedPair(new ThrowTarget('throw/'), 'key', 'value'); }
catch (LogicException $e) { echo $e->getMessage(), "\n"; }
try { framedPair($left, [], 'bad'); }
catch (TypeError $e) { echo "argument type\n"; }
try { relayResult([false, $last], true); }
catch (TypeError $e) { echo "result type\n"; }
$alias =& $last;
var_dump(relayResult([&$alias, $last], true) === $alias);
var_dump(framedPair($left, 'after/', 'ok'), fromClosure($callback, 'done'));

function maybeReturn($value, $ok): string {
    if ($ok) return $value . '!';
}
function throughMaybe($value, $ok): string {
    return maybeReturn($value, $ok);
}
for ($i = 0; $i < 120; ++$i) throughMaybe($dynamic, true);
try { throughMaybe('missing', false); }
catch (TypeError $e) { echo "missing return\n"; }
var_dump(throughMaybe('resumed', true));
