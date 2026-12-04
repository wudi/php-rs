--TEST--
Ev releases the old registration when callback cleanup rebuilds a watcher
--EXTENSIONS--
ev
--FILE--
<?php
final class JobData {
    public function __construct(private string $name) {}

    public function __destruct() {
        echo 'dispose ', $this->name, " data\n";
    }
}

final class TimerCleanup {
    public WeakReference $watcher;

    public function __construct(private bool $assign = false) {}

    public function __invoke(): void {
        echo "unexpected old timer callback\n";
    }

    public function __destruct() {
        $timer = $this->watcher->get();
        if ($this->assign) {
            $timer->data = new JobData('temporary');
            echo "callback cleanup returned\n";
            return;
        }
        printf("old timer active=%d data=%d\n", $timer->is_active, $timer->data instanceof JobData);
        self::rebuild($timer);
    }

    public static function rebuild(EvTimer $timer): void {
        $timer->__construct(0, 0, static function (EvTimer $timer): void {
            echo 'new timer callback ', $timer->data, "\n";
        }, 'replacement');
        $GLOBALS['survivor'] = $timer;
    }
}

final class TimerDataReload {
    public WeakReference $watcher;

    public function __destruct() {
        $timer = $this->watcher->get();
        printf("retiring data=%d\n", $timer->data === $this);
        TimerCleanup::rebuild($timer);
    }
}

final class PeriodicCallback {
    public function __invoke(): void {
        echo "unexpected old periodic callback\n";
    }

    public function __destruct() {
        echo "dispose periodic callback\n";
    }
}

final class PeriodicCleanup {
    public WeakReference $watcher;

    public function __invoke(EvPeriodic $watcher, float $now): float {
        return $now + 60;
    }

    public function __destruct() {
        $periodic = $this->watcher->get();
        printf("old periodic active=%d data=%d\n", $periodic->is_active, $periodic->data instanceof JobData);
        $periodic->__construct(0, 0, null, static function (EvPeriodic $periodic): void {
            echo 'new periodic callback ', $periodic->data, "\n";
            $periodic->stop();
        }, 'replacement');
        $GLOBALS['survivor'] = $periodic;
    }
}

function dispatchReplacement(): void {
    $watcher = $GLOBALS['survivor'];
    printf("replacement active=%d data=%s\n", $watcher->is_active, $watcher->data);
    Ev::run(Ev::RUN_NOWAIT);
    unset($GLOBALS['survivor']);
}

$cleanup = new TimerCleanup();
$timer = new EvTimer(60, 0, $cleanup, new JobData('timer'));
$cleanup->watcher = WeakReference::create($timer);
unset($cleanup, $timer);
dispatchReplacement();

$cleanup = new PeriodicCleanup();
$periodic = new EvPeriodic(0, 0, $cleanup, new PeriodicCallback(), new JobData('periodic'));
$cleanup->watcher = WeakReference::create($periodic);
unset($cleanup, $periodic);
dispatchReplacement();

$data = new TimerDataReload();
$cleanup = new TimerCleanup(assign: true);
$timer = new EvTimer(60, 0, $cleanup, $data);
$cleanup->watcher = $data->watcher = WeakReference::create($timer);
unset($data, $cleanup, $timer);
dispatchReplacement();
echo "done\n";
?>
--EXPECT--
old timer active=0 data=1
dispose timer data
replacement active=1 data=replacement
new timer callback replacement
old periodic active=1 data=1
dispose periodic callback
dispose periodic data
replacement active=1 data=replacement
new periodic callback replacement
retiring data=1
callback cleanup returned
dispose temporary data
replacement active=1 data=replacement
new timer callback replacement
done
