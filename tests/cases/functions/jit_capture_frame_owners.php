<?php
declare(strict_types=1);

function retain(Closure $read): Closure { return $read; }

class FrameOwner {
    public function __construct(private string $prefix) {}

    public function zero() { return static::class; }
    public function one($value) { return $this->prefix . $value; }
    public function pair($left, $right) {
        static $visits = 0;
        ++$visits;
        return [$this->one($left), $right, func_get_args()];
    }
    public static function accept($value) { return [static::class, $value]; }

    public function send($row, $suffix) {
        $name = $this->zero();
        $saved = retain(fn() => [$this->prefix, static::class, $row, $suffix]);
        $mapped = array_map(static fn($v) => $v . $suffix, array_values($row));
        $row[] = 'changed';
        return [$saved, $mapped, $this->pair($name, $suffix),
            $this->pair($this->one($suffix), $row, $suffix),
            FrameOwner::accept([$row, $mapped]), static::accept([$suffix])];
    }
}

class DerivedOwner extends FrameOwner {}

function counter($label, &$count) {
    return retain(static function () use ($label, &$count) {
        if (++$count === 3) throw new RuntimeException($label);
        return [$label, $count];
    });
}

$base = new FrameOwner('base-');
$child = new DerivedOwner('child-');
for ($i = 0; $i < 180; ++$i) {
    $owner = $i % 2 ? $child : $base;
    [$read, $mapped, $pair, $extra, $fixed, $late] = $owner->send(['key' => 'v'], (string)$i);
    $n = 0;
    $next = counter("step$i", $n);
    $next();
}
$older = $read;
[$read] = $base->send(['new'], '!');
var_dump($older !== $read, $older(), $read(), $mapped, $pair, $extra, $fixed, $late);
var_dump($next(), $n);
try {
    $next();
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
var_dump($n, $next());

$weak = WeakReference::create($child);
unset($child, $owner);
var_dump($weak->get() !== null);
unset($older);
gc_collect_cycles();
var_dump($weak->get() === null);
