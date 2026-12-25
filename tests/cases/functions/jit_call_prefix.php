<?php
// Later arguments can mutate earlier sources, reenter PHP, or suspend the call.
class PrefixSource {
    public $value = 4;
    public $data = ['k' => 7];

    public function __get($name) {
        echo "get $name\n";
        throw new LogicException("missing $name");
    }
}

class PrefixResult {
    public function __construct(public $before, public $after) {}

    public static function snapshot($first, $second, $last) {
        return [$first, $second, $last];
    }
}

function prefixRead($src, $key, $next) {
    return PrefixResult::snapshot($src->value, $src->data[$key], $next($src));
}

function prefixChange($src, $fn) {
    return $fn('start', $src->value, $src->data['k'], $src->value + 1);
}

function prefixNew($src) {
    return new PrefixResult($src->value, ++$src->value);
}

$src = new PrefixSource;
$step = static fn($s) => ++$s->value;
$read = static fn($tag, $a, $b, $last) => [$tag, $a, $b, $last];
$write = static function ($tag, &$a, &$b, $last) {
    $a += $last;
    ++$b;
    return [$tag, $a, $b, $last];
};
for ($i = 0; $i < 200; ++$i) {
    $a = prefixRead($src, 'k', $step);
    $b = prefixChange($src, $read);
    $c = prefixNew($src);
}
var_dump($a, $b, $c->before, $c->after, prefixChange($src, $write));

set_error_handler(static function ($level, $message) {
    throw new ErrorException($message);
});
try {
    prefixRead($src, 'bad', $step);
} catch (ErrorException $e) {
    echo $e->getMessage(), "\n";
} finally {
    restore_error_handler();
}
var_dump($src->value, $src->data);

$fiber = new Fiber(static function () use ($src) {
    return prefixRead($src, 'k', static fn($s) => Fiber::suspend($s->value));
});
var_dump($fiber->start());
$src->value = 99;
$src->data['k'] = 12;
$fiber->resume(23);
var_dump($fiber->getReturn());
unset($src->value);
try {
    prefixRead($src, 'k', $step);
} catch (LogicException $e) {
    echo $e->getMessage(), "\n";
}
$src->value = 1;
var_dump(prefixRead($src, 'k', $step));

// An exception in a later argument must release the earlier temporary once.
class PrefixMarker {
    public function __construct(private bool $show) {}
    public function __destruct() {
        if ($this->show) echo "released\n";
    }
}
function prefixThrow($n, $fail) {
    return PrefixResult::snapshot($n, new PrefixMarker($fail),
        $fail ? throw new Exception('argument') : 0);
}
for ($i = 0; $i < 200; ++$i) prefixThrow($i, false);
try {
    prefixThrow(0, true);
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
