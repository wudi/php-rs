--TEST--
Ev detaches watchers and keeps the retiring loop data readable during cleanup
--EXTENSIONS--
ev
--FILE--
<?php
class ShutdownTimer extends EvTimer {
    public function __destruct() {
        echo "timer destructor\n";
        var_dump($this->is_active, $this->is_pending, $this->data);
    }
}

class PendingJobConfiguration {
    public function __construct(private EvTimer $watcher, private WeakReference $loop) {}

    public function __destruct() {
        echo "release custom configuration\n";
        var_dump($this->loop->get()?->data === $this);
        var_dump($this->watcher->getLoop(), $this->watcher->remaining, $this->watcher->clear());
    }
}

$loop = EvLoop::defaultLoop();

$custom = new EvLoop();
$detached = $custom->timer(60.0, 2.0, static function (): void {
    echo "detached callback\n";
});
$detached->feed(Ev::CUSTOM);
$custom->data = new PendingJobConfiguration($detached, WeakReference::create($custom));
unset($custom);
echo "detached watcher\n";
var_dump($detached->is_active, $detached->is_pending);
$detached->again();
$detached->invoke(Ev::CUSTOM);
var_dump($detached->getLoop(), $detached->remaining, $detached->clear());
$detached->stop();
var_dump($detached->is_active, $detached->is_pending);
$detached->start();
var_dump($detached->is_active, $detached->is_pending);
unset($detached);

$w = new ShutdownTimer(60, 2, function(){}, 'job');
$w->data = ['self'=>$w];
$w->feed(Ev::CUSTOM);
register_shutdown_function(static function () { echo "shutdown\n"; });
unset($w);
echo "done\n";
--EXPECT--
release custom configuration
bool(true)
NULL
float(0)
int(0)
detached watcher
bool(true)
bool(true)
NULL
float(0)
int(0)
bool(true)
bool(true)
bool(true)
bool(true)
done
shutdown
timer destructor
bool(true)
bool(true)
NULL
