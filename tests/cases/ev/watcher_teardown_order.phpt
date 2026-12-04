--TEST--
Ev cleans up queued retry watchers before their userland destructors
--EXTENSIONS--
ev
--FILE--
<?php
class RetryCleanup {
    public function __construct(private string $name) {}
    public function __invoke(EvWatcher $watcher, float $now): float {
        return $now + 60.0;
    }
    public function __destruct() {
        echo 'release ', $this->name, "\n";
    }
}

class RetryTimer extends EvTimer {
    public static ?self $saved = null;
    public function __destruct() {
        echo "timer destructor\n";
        var_dump($this->is_active, $this->is_pending, $this->data);
        self::$saved = $this;
    }
}

class RetryPeriodic extends EvPeriodic {
    public function __destruct() {
        echo "periodic destructor\n";
        var_dump($this->is_active, $this->is_pending, $this->data);
    }
}

class QueueFile extends EvStat {
    public function __destruct() {
        echo "stat destructor\n";
        var_dump($this->is_active, $this->is_pending, $this->data);
    }
}

$timer = new RetryTimer(60.0, 0.0, new RetryCleanup('timer callback'), new RetryCleanup('timer data'));
$timer->feed(Ev::CUSTOM);
var_dump($timer->is_active, $timer->is_pending);
unset($timer);
echo "saved\n";
var_dump(RetryTimer::$saved->is_active, RetryTimer::$saved->data);
RetryTimer::$saved = null;

$periodic = new RetryPeriodic(0.0, 0.0, new RetryCleanup('scheduler'), new RetryCleanup('periodic callback'), new RetryCleanup('periodic data'));
unset($periodic);

$path = tempnam(sys_get_temp_dir(), 'ev-queue-');
$stat = new QueueFile($path, 1.0, new RetryCleanup('file callback'), new RetryCleanup('file data'));
$stat->feed(Ev::CUSTOM);
unset($stat);
unlink($path);

Ev::run(Ev::RUN_NOWAIT);
echo "done\n";
--EXPECT--
bool(true)
bool(true)
release timer callback
release timer data
timer destructor
bool(false)
bool(false)
NULL
saved
bool(false)
NULL
release scheduler
release periodic callback
release periodic data
periodic destructor
bool(false)
bool(false)
NULL
release file callback
release file data
stat destructor
bool(false)
bool(false)
NULL
done
