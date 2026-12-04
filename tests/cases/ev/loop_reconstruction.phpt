--TEST--
EvLoop reloads a job reactor and keeps default-loop ownership across reconstruction
--EXTENSIONS--
ev
--FILE--
<?php
class QueueConfiguration {
    public function __construct(public string $name) {}

    public function __destruct() {
        echo 'release ', $this->name, "\n";
    }
}

$configuration = new QueueConfiguration('original');
$original = WeakReference::create($configuration);
$loop = new EvLoop(data: $configuration);
unset($configuration);

$queued = $loop->timer(0, 0, static function () use ($loop): void {
    echo 'queued job sees ', $loop->data->name, "\n";
}, priority: -1);
$reload = $loop->timer(0, 0, static function () use ($loop): void {
    echo "reload reactor\n";
    $loop->__construct(data: new QueueConfiguration('replacement'));
}, priority: 1);
$loop->run();
var_dump($original->get() !== null);

$next = $loop->timer(0, 0, static function () use ($loop): void {
    echo 'new job sees ', $loop->data->name, "\n";
});
$loop->run();
unset($reload, $queued, $next, $loop);
var_dump($original->get() !== null);

$default = EvLoop::defaultLoop();
$default->data = 'original';
$defaultJob = $default->timer(0, 0, static function (EvTimer $job) use ($default): void {
    $owner = $job->getLoop();
    var_dump($owner === $default, $owner->data);
}, priority: -1);
$defaultReload = $default->timer(0, 0, static function () use ($default): void {
    $default->__construct(data: 'replacement');
}, priority: 1);
$default->run();
var_dump(EvLoop::defaultLoop() === $default, $default->is_default_loop);
unset($defaultJob, $defaultReload, $default);

register_shutdown_function(static function () use ($original): void {
    echo "shutdown\n";
    var_dump($original->get() !== null);
});
--EXPECT--
reload reactor
queued job sees replacement
bool(true)
new job sees replacement
release replacement
bool(true)
bool(true)
string(11) "replacement"
bool(true)
bool(false)
shutdown
bool(true)
release original
