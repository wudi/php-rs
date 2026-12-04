--TEST--
Ev honors the selected backend and delivers queued and pending signals on the default loop
--EXTENSIONS--
ev
pcntl
--FILE--
<?php
$previous = getenv('LIBEV_FLAGS');
putenv('LIBEV_FLAGS=' . Ev::BACKEND_SELECT);
$loop = EvLoop::defaultLoop();
$explicit = new EvLoop(Ev::BACKEND_POLL | Ev::FLAG_NOENV);
var_dump(Ev::backend() === Ev::BACKEND_SELECT, $explicit->backend() === Ev::BACKEND_POLL);
$required = Ev::BACKEND_SELECT | Ev::BACKEND_POLL;
var_dump((Ev::supportedBackends() & $required) === $required);
var_dump((Ev::recommendedBackends() & ~Ev::supportedBackends()) === 0,
    (Ev::embeddableBackends() & Ev::BACKEND_SELECT) === 0);
var_dump(Ev::depth(), Ev::iteration());
Ev::nowUpdate();
var_dump(Ev::now() > 0., Ev::time() > 0., Ev::verify(), $explicit->verify());
if ($previous === false) {
    putenv('LIBEV_FLAGS');
} else {
    putenv('LIBEV_FLAGS=' . $previous);
}

$received = [];
$onSignal = static function (EvSignal $watcher, int $events) use (&$received, $loop): void {
    $received[] = [$watcher->signum, $events === Ev::SIGNAL, $watcher->getLoop() === $loop, Ev::depth()];
    $watcher->stop();
};
$reload = EvSignal::createStopped(SIGUSR1, $onSignal);
$snapshot = EvSignal::createStopped(SIGUSR2, $onSignal);
$reload->start();
$snapshot->start();
Ev::feedSignal(SIGUSR1);
Ev::run(Ev::RUN_NOWAIT);
Ev::feedSignalEvent(SIGUSR2);
$loop->invokePending();
var_dump($received === [[SIGUSR1, true, true, 1], [SIGUSR2, true, true, 0]]);

$deliveries = [];
$onSharedSignal = static function (EvSignal $watcher, int $events) use (&$deliveries, $loop): void {
    $deliveries[] = [$watcher->data, $events === Ev::SIGNAL, $watcher->getLoop() === $loop];
    $watcher->stop();
};
$logging = $loop->signal(SIGUSR1, $onSharedSignal, 'logging');
$metrics = $loop->signal(SIGUSR1, $onSharedSignal, 'metrics');
Ev::feedSignalEvent(SIGUSR1);
var_dump($logging->is_pending, $metrics->is_pending);
$logging->stop();
var_dump($logging->is_pending, $metrics->is_pending);
$loop->invokePending();
var_dump($deliveries === [['metrics', true, true]]);
?>
--EXPECT--
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
int(0)
int(0)
bool(true)
bool(true)
NULL
NULL
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
bool(true)
