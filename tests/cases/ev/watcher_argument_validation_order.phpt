--TEST--
Ev validates stat paths and embedded loop arguments before coercing later arguments
--EXTENSIONS--
ev
--INI--
zend.exception_ignore_args=0
--FILE--
<?php
$callback = static function (): void {};
$loop = new EvLoop(Ev::BACKEND_SELECT | Ev::FLAG_NOENV);
$stat = EvStat::createStopped(__FILE__, 0, $callback);
$invalid = "logs\0archive";
$stringable = new class {
    public function __toString(): string {
        echo "coercing path\n";
        return "logs\0archive";
    }
};

foreach ([
    static fn() => EvStat::createStopped($invalid, [], $callback),
    static fn() => EvStat::createStopped($stringable, 1, $callback, priority: 2.3),
    static fn() => new EvStat($invalid, [], $callback),
    static fn() => $loop->stat($invalid, [], $callback),
    static fn() => $stat->set($invalid, []),
] as $call) {
    try {
        $call();
    } catch (ValueError $error) {
        echo $error->getMessage(), "\n";
        var_dump($error->getTrace()[0]['args'][0] === $invalid);
    }
}
var_dump($stat->path === __FILE__);

foreach ([
    static fn() => EvEmbed::createStopped([], $callback, null, 2.3),
    static fn() => $loop->embed([], $callback, null, 2.3),
    static fn() => new EvEmbed([], $callback, null, 2.3),
] as $call) {
    try {
        $call();
    } catch (TypeError $error) {
        echo $error->getMessage(), "\n";
    }
}

set_error_handler(static function (int $level, string $message): bool {
    echo $level === E_DEPRECATED ? "coercing priority\n" : "$message\n";
    return true;
});
var_dump(EvEmbed::createStopped($loop, $callback, null, 2.3));
restore_error_handler();
?>
--EXPECT--
EvStat::createStopped(): Argument #1 ($path) must not contain any null bytes
bool(true)
coercing path
EvStat::createStopped(): Argument #1 ($path) must not contain any null bytes
bool(true)
EvStat::__construct(): Argument #1 ($path) must not contain any null bytes
bool(true)
EvLoop::stat(): Argument #1 ($path) must not contain any null bytes
bool(true)
EvStat::set(): Argument #1 ($path) must not contain any null bytes
bool(true)
bool(true)
EvEmbed::createStopped(): Argument #1 ($other) must be of type EvLoop, array given
EvLoop::embed(): Argument #1 must be of type EvLoop, array given
EvEmbed::__construct(): Argument #1 ($other) must be of type EvLoop, array given
coercing priority
EvEmbed::createStopped(): Passed loop is not embeddable. Check out your backends.
NULL
