<?php
declare(strict_types=1);

class Reading {
    public function __construct(public mixed $value) {}
    public function get(): mixed {
        return $this->value;
    }
    public static function kind(): string { return static::class; }
    public function read(): array { return [static::kind(), $this->get()]; }
}
class DerivedReading extends Reading {
    public function get(): mixed {
        if ($this->value < 0) throw new DomainException('negative');
        return $this->value + 1;
    }
}
function observe(Reading $r): array { return [$r->get(), $r->read()]; }

$r = new Reading(4);
for ($i = 0; $i < 256; ++$i) $warm = observe($r);
var_dump($warm);
set_time_limit(30);
var_dump(observe(new DerivedReading(5)));
set_time_limit(0);
try { observe(new DerivedReading(-1)); }
catch (DomainException $e) { echo $e->getMessage(), "\n"; }

if (function_exists('pcov\\start') && pcov\enabled()) {
    $line = (new ReflectionMethod(Reading::class, 'get'))->getStartLine() + 1;
    pcov\start();
    observe($r);
    pcov\stop();
    $hits = pcov\collect(pcov\inclusive, [__FILE__]);
    if (($hits[__FILE__][$line] ?? 0) !== 1) throw new Exception('missing getter');
}

$alias =& $r->value;
if (function_exists('pcntl_async_signals') && function_exists('posix_kill')) {
    pcntl_signal(SIGUSR1, function () use (&$alias) { $alias = 17; });
    $previous = pcntl_async_signals(true);
    try {
        observe($r);
        posix_kill(posix_getpid(), SIGUSR1);
        var_dump(observe($r));
    } finally {
        pcntl_async_signals($previous);
        pcntl_signal(SIGUSR1, SIG_DFL);
    }
}

$alias = new stdClass;
$alias->cycle = $alias;
$weak = WeakReference::create($alias);
$saved = observe($r);
$alias = 9;
gc_collect_cycles();
var_dump($weak->get() === $saved[0], $saved[0] === $saved[1][1]);
unset($saved);
gc_collect_cycles();
var_dump($weak->get(), observe($r));
