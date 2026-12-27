<?php
// A completed inner call may feed several more calls before native execution resumes.
final class NestedInput {
    public int $value = 3;
    public array $log = [];

    public function read($mode) {
        $this->log[] = 'read';
        if ($mode === 'throw') throw new LogicException('read');
        if ($mode === 'suspend') return Fiber::suspend($this->value);
        return $this->value++;
    }

    public function &alias() {
        return $this->value;
    }

    public function combine($first, $second, $third) {
        $this->log[] = 'combine';
        return [$first, $second, $third];
    }
}

function nestedSends($src, $mode, $fn, $items) {
    return json_encode($src->combine(
        $src->value,
        $fn($src->read($mode), $src->value, $items['key']),
        $src->value
    ));
}

function nestedAlias($src, $fn) {
    return json_encode($fn($src->alias(), $src->value, 11));
}

$src = new NestedInput;
$read = static fn($a, $b, $c) => [$a, $b, $c];
$write = static function (&$a, $b, $c) {
    $a += $c;
    return [$a, $b, $c];
};
$items = ['key' => 7];
for ($i = 0; $i < 200; ++$i) {
    $result = nestedSends($src, '', $read, $items);
    $alias = nestedAlias($src, $read);
}
var_dump($result, $alias, nestedAlias($src, $write), $src->value);
$src->log = [];
try {
    nestedSends($src, 'throw', $read, $items);
} catch (LogicException $e) {
    echo $e->getMessage(), "\n";
}
set_error_handler(static function ($level, $message, $file, $line) {
    throw new ErrorException("$message on $line");
});
try {
    nestedSends($src, '', $read, []);
} catch (ErrorException $e) {
    echo $e->getMessage(), "\n";
} finally {
    restore_error_handler();
}
$fiber = new Fiber(static fn() => nestedSends($src, 'suspend', $read, $items));
var_dump($fiber->start());
$src->value = 1000;
$fiber->resume(42);
var_dump($fiber->getReturn(), $src->log);

// A nested argument must run once, with the outer call's late-bound class intact.
class NestedScope {
    public static function label(int $n): string { return static::class . $n; }
    public static function forwarded(NestedInput $src): string {
        return self::label($src->read(''));
    }
}
class NestedChild extends NestedScope {}
function nestedNamed(NestedInput $src): string {
    return NestedChild::label($src->read(''));
}
$src = new NestedInput;
for ($i = 0; $i < 120; ++$i) {
    $named = nestedNamed($src);
    $base = NestedScope::forwarded($src);
    $child = NestedChild::forwarded($src);
}
var_dump($named, $base, $child, $src->value);

// Force framed calls and inspect a temporary owner before and after unwinding.
final class SendValue {
    public bool $log = false;
    function __destruct() { if ($this->log) echo "released\n"; }
}
final class SendOwner {
    function inspect($throw, $arg, $dump) {
        echo '';
        if ($dump) {
            debug_zval_dump($arg);
            if ($throw) {
                $arg->log = true;
                unset($arg);
                echo "after unset\n";
                throw new LogicException('caught');
            }
        }
    }
    function make() { return new SendValue; }
    function exercise($dump) {
        $this->inspect(false, $this, $dump);
        $this->inspect(true, $this->make(), $dump);
    }
}
$owner = new SendOwner;
for ($i = 0; $i < 160; ++$i) $owner->exercise(false);
try { $owner->exercise(true); }
catch (LogicException $e) { echo $e->getMessage(), "\n"; }
debug_zval_dump($owner);
