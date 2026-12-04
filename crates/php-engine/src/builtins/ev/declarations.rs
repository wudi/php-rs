use super::*;

macro_rules! class {
    ($name:literal, $lower:literal, $declaration:expr, [$($method:literal => $handler:ident),* $(,)?]) => {
        ClassDefinition {
            name: $name,
            declaration: $declaration,
            handlers: &BuiltinClass {
                no_clone: true,
                ..BuiltinClass::new($lower, &[$(($method, $handler)),*])
            },
            clone: None,
        }
    };
}

pub(super) const CLASSES: &[ClassDefinition] = &[
    class!(
        "Ev",
        "ev",
        r"final class Ev {
            public const FLAG_AUTO = 0, FLAG_NOENV = 16777216, FLAG_FORKCHECK = 33554432,
                FLAG_NOINOTIFY = 1048576, FLAG_SIGNALFD = 2097152, FLAG_NOSIGMASK = 4194304;
            public const RUN_NOWAIT = 1, RUN_ONCE = 2;
            public const BREAK_CANCEL = 0, BREAK_ONE = 1, BREAK_ALL = 2;
            public const MINPRI = -2, MAXPRI = 2;
            public const READ = 1, WRITE = 2, TIMER = 256, PERIODIC = 512, SIGNAL = 1024,
                CHILD = 2048, STAT = 4096, IDLE = 8192, PREPARE = 16384, CHECK = 32768,
                EMBED = 65536, CUSTOM = 16777216, ERROR = -2147483648;
            public const BACKEND_SELECT = 1, BACKEND_POLL = 2, BACKEND_EPOLL = 4,
                BACKEND_KQUEUE = 8, BACKEND_DEVPOLL = 16, BACKEND_PORT = 32,
                BACKEND_ALL = 255, BACKEND_MASK = 65535;
            final public static function supportedBackends(): int {}
            final public static function recommendedBackends(): int {}
            final public static function embeddableBackends(): int {}
            final public static function sleep(float $seconds): void {}
            final public static function time(): float {}
            final public static function feedSignal(int $signum): void {}
            final public static function feedSignalEvent(int $signum): void {}
            final public static function run(int $flags = 0): void {}
            final public static function now(): float {}
            final public static function stop(int $how = 0): void {}
            final public static function iteration(): int {}
            final public static function depth(): int {}
            final public static function backend(): int {}
            final public static function nowUpdate(): void {}
            final public static function suspend(): void {}
            final public static function resume(): void {}
            final public static function verify(): void {}
        }",
        [
            "supportedbackends" => supported_backends,
            "recommendedbackends" => recommended_backends,
            "embeddablebackends" => embeddable_backends,
            "sleep" => sleep,
            "time" => time,
            "feedsignal" => feed_signal,
            "feedsignalevent" => feed_signal_event,
            "run" => run,
            "now" => now,
            "stop" => stop,
            "iteration" => iteration,
            "depth" => depth,
            "backend" => backend,
            "nowupdate" => now_update,
            "suspend" => suspend,
            "resume" => resume,
            "verify" => verify,
        ]
    ),
    class!(
        "EvLoop",
        "evloop",
        r"final class EvLoop {
            public $data = null, $backend = null, $is_default_loop = null, $iteration = null,
                $pending = null, $io_interval = null, $timeout_interval = null, $depth = null;
            public function __construct(int $flags = Ev::FLAG_AUTO, mixed $data = null, float $io_interval = 0.0, float $timeout_interval = 0.0) {}
            public static function defaultLoop(int $flags = Ev::FLAG_AUTO, mixed $data = null, float $io_interval = 0.0, float $timeout_interval = 0.0): EvLoop {}
            public function loopFork(): void {}
            public function verify(): void {}
            public function invokePending(): void {}
            public function nowUpdate(): void {}
            public function suspend(): void {}
            public function resume(): void {}
            public function backend(): int {}
            public function now(): float {}
            public function run(int $flags = 0): void {}
            public function stop(int $how = 0): void {}
            final public function io(mixed $fd, int $events, mixed $callback, mixed $data = null, int $priority = 0): EvIo {}
            final public function timer(float $after, float $repeat, mixed $callback, mixed $data = null, int $priority = 0): EvTimer {}
            final public function periodic(float $offset, float $interval, mixed $reschedule_cb, mixed $callback, mixed $data = null, int $priority = 0): EvPeriodic {}
            final public function signal(int $signum, mixed $callback, mixed $data = null, int $priority = 0): EvSignal {}
            final public function child(int $pid, bool $trace, mixed $callback, mixed $data = null, int $priority = 0): EvChild {}
            final public function stat(string $path, float $interval, mixed $callback, mixed $data = null, int $priority = 0): EvStat {}
            final public function idle(mixed $callback, mixed $data = null, int $priority = 0): EvIdle {}
            final public function check(): EvCheck {}
            final public function prepare(): EvPrepare {}
            final public function embed(): EvEmbed {}
            final public function fork(): EvFork {}
        }",
        [
            "__construct" => loop_new,
            "defaultloop" => default_loop,
            "loopfork" => loop_fork,
            "verify" => verify,
            "invokepending" => invoke_pending,
            "nowupdate" => now_update,
            "suspend" => suspend,
            "resume" => resume,
            "backend" => backend,
            "now" => now,
            "run" => run,
            "stop" => stop,
            "io" => loop_io,
            "timer" => loop_timer,
            "periodic" => loop_periodic,
            "signal" => loop_signal,
            "child" => loop_child,
            "stat" => loop_stat,
            "idle" => loop_idle,
            "check" => loop_check,
            "prepare" => loop_prepare,
            "embed" => loop_embed,
            "fork" => loop_fork_watcher,
        ]
    ),
    class!(
        "EvWatcher",
        "evwatcher",
        r"abstract class EvWatcher {
            public $is_active = null, $data = null, $is_pending = null, $priority = null;
            public function start(): void {}
            public function stop(): void {}
            public function clear(): int {}
            public function invoke(int $revents): void {}
            public function feed(int $revents): void {}
            public function getLoop(): ?EvLoop {}
            public function keepalive(bool $value = true): bool {}
            public function setCallback(mixed $callback): void {}
        }",
        [
            "start" => watcher_start, "stop" => watcher_stop, "clear" => watcher_clear,
            "invoke" => watcher_invoke, "feed" => watcher_feed, "getloop" => watcher_get_loop,
            "keepalive" => watcher_keepalive, "setcallback" => watcher_set_callback,
        ]
    ),
    class!(
        "EvIo",
        "evio",
        r"class EvIo extends EvWatcher {
            public $fd = null, $events = null;
            public function __construct(mixed $fd, int $events, mixed $callback, mixed $data = null, int $priority = 0) {}
            final public static function createStopped(mixed $fd, int $events, mixed $callback, mixed $data = null, int $priority = 0): EvIo {}
            public function set(mixed $fd, int $events): void {}
        }",
        [
            "__construct" => io_new, "createstopped" => io_create_stopped,
            "set" => watcher_set,
        ]
    ),
    class!(
        "EvTimer",
        "evtimer",
        r"class EvTimer extends EvWatcher {
            public $repeat = null, $remaining = null;
            public function __construct(float $after, float $repeat, mixed $callback, mixed $data = null, int $priority = 0) {}
            final public static function createStopped(float $after, float $repeat, mixed $callback, mixed $data = null, int $priority = 0): EvTimer {}
            public function set(float $after, float $repeat): void {}
            public function again(): void {}
        }",
        [
            "__construct" => timer_new, "createstopped" => timer_create_stopped,
            "set" => watcher_set, "again" => timer_again,
        ]
    ),
    class!(
        "EvPeriodic",
        "evperiodic",
        r"class EvPeriodic extends EvWatcher {
            public $offset = null, $interval = null;
            public function __construct(float $offset, float $interval, mixed $reschedule_cb, mixed $callback, mixed $data = null, int $priority = 0) {}
            final public static function createStopped(float $offset, float $interval, mixed $reschedule_cb, mixed $callback, mixed $data = null, int $priority = 0): EvPeriodic {}
            public function set(float $offset, float $interval, mixed $reschedule_cb = null): void {}
            public function again(): void {}
            public function at(): float {}
        }",
        [
            "__construct" => periodic_new, "createstopped" => periodic_create_stopped,
            "set" => watcher_set, "again" => periodic_again, "at" => periodic_at,
        ]
    ),
    class!(
        "EvSignal",
        "evsignal",
        r"class EvSignal extends EvWatcher {
            public $signum = null;
            public function __construct(int $signum, mixed $callback, mixed $data = null, int $priority = 0) {}
            final public static function createStopped(int $signum, mixed $callback, mixed $data = null, int $priority = 0): EvSignal {}
            public function set(int $signum): void {}
        }",
        [
            "__construct" => signal_new, "createstopped" => signal_create_stopped,
            "set" => watcher_set,
        ]
    ),
    class!(
        "EvChild",
        "evchild",
        r"class EvChild extends EvWatcher {
            public $pid = null, $rpid = null, $rstatus = null;
            public function __construct(int $pid, bool $trace, mixed $callback, mixed $data = null, int $priority = 0) {}
            final public static function createStopped(int $pid, bool $trace, mixed $callback, mixed $data = null, int $priority = 0): EvChild {}
            public function set(int $pid, bool $trace): void {}
        }",
        [
            "__construct" => child_new, "createstopped" => child_create_stopped,
            "set" => watcher_set,
        ]
    ),
    class!(
        "EvStat",
        "evstat",
        r"class EvStat extends EvWatcher {
            public $path = null, $interval = null;
            public function __construct(string $path, float $interval, mixed $callback, mixed $data = null, int $priority = 0) {}
            final public static function createStopped(string $path, float $interval, mixed $callback, mixed $data = null, int $priority = 0): EvStat {}
            public function set(string $path, float $interval): void {}
            public function attr(): mixed {}
            public function prev(): mixed {}
            public function stat(): bool {}
        }",
        [
            "__construct" => stat_new, "createstopped" => stat_create_stopped,
            "set" => watcher_set, "attr" => stat_attr, "prev" => stat_prev, "stat" => stat_refresh,
        ]
    ),
    class!(
        "EvIdle",
        "evidle",
        r"class EvIdle extends EvWatcher {
            public function __construct(mixed $callback, mixed $data = null, int $priority = 0) {}
            final public static function createStopped(mixed $callback, mixed $data = null, int $priority = 0): EvIdle {}
        }",
        [
            "__construct" => idle_new, "createstopped" => idle_create_stopped,
        ]
    ),
    class!(
        "EvCheck",
        "evcheck",
        r"class EvCheck extends EvWatcher {
            public function __construct(mixed $callback, mixed $data = null, int $priority = 0) {}
            final public static function createStopped(mixed $callback, mixed $data = null, int $priority = 0): EvCheck {}
        }",
        [
            "__construct" => check_new, "createstopped" => check_create_stopped,
        ]
    ),
    class!(
        "EvPrepare",
        "evprepare",
        r"class EvPrepare extends EvWatcher {
            public function __construct(mixed $callback, mixed $data = null, int $priority = 0) {}
            final public static function createStopped(mixed $callback, mixed $data = null, int $priority = 0): EvPrepare {}
        }",
        [
            "__construct" => prepare_new, "createstopped" => prepare_create_stopped,
        ]
    ),
    class!(
        "EvEmbed",
        "evembed",
        r"class EvEmbed extends EvWatcher {
            public $embed = null;
            public function __construct(EvLoop $other, mixed $callback, mixed $data = null, int $priority = 0) {}
            final public static function createStopped(EvLoop $other, mixed $callback, mixed $data = null, int $priority = 0): EvEmbed {}
            public function set(EvLoop $other): void {}
            public function sweep(): void {}
        }",
        [
            "__construct" => embed_new, "createstopped" => embed_create_stopped,
            "set" => watcher_set, "sweep" => embed_sweep,
        ]
    ),
    class!(
        "EvFork",
        "evfork",
        r"class EvFork extends EvWatcher {
            public function __construct(EvLoop $loop, mixed $callback, mixed $data = null, int $priority = 0) {}
            final public static function createStopped(EvLoop $loop, mixed $callback, mixed $data = null, int $priority = 0): EvFork {}
        }",
        [
            "__construct" => fork_new, "createstopped" => fork_create_stopped,
        ]
    ),
];
