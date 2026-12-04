--TEST--
Ev retry timer keeps its property-hook iterator when the queue replaces its watcher
--EXTENSIONS--
ev
--FILE--
<?php
class RetryTimer extends EvTimer {
    public int $attempt = 0 { &get { return $this->attempt; } }
}

class BackoffTimer extends RetryTimer {
    public string $label { get => 'queued'; }
}

$callback = static function (RetryTimer $timer): void {
    echo $timer->data, ' attempt ', $timer->attempt, "\n";
};
$first = new RetryTimer(60, 0, $callback, 'first');
$second = new RetryTimer(60, 0, $callback, 'second');
$first->stop();
$second->stop();

$marker = new stdClass();
$current = $first;
$queued =& $current;
foreach ($current as $name => &$value) {
    if ($current === $first) {
        $queued = $second;
        $during = new stdClass();
        echo 'iterator handles ', spl_object_id($during) - spl_object_id($marker) - 1, "\n";
    }
    if ($name === 'attempt' && is_int($value)) {
        ++$value;
    }
    if ($name === 'data' && is_string($value)) {
        echo 'inspected ', $value, "\n";
    }
}
unset($value);

$released = new stdClass();
echo 'released handle ', spl_object_id($released) - spl_object_id($marker), "\n";
echo 'queued ', $current->data, "\n";
foreach ([$first, $second] as $retry) {
    $retry->set(0, 0);
    $retry->start();
    Ev::run();
}

$plain = EvTimer::createStopped(60, 0, $callback, 'plain');
$backoff = new BackoffTimer(60, 0, $callback, 'backoff');
$backoff->stop();
$current = $plain;
foreach ($current as $name => &$value) {
    if ($current === $plain) {
        $queued = $backoff;
    }
    if ($name === 'attempt') {
        ++$value;
    }
    if ($name === 'data') {
        echo 'inspected ', $value, "\n";
    }
}
unset($value);
$backoff->set(0, 0);
$backoff->start();
Ev::run();
--EXPECT--
iterator handles 1
inspected first
released handle 1
queued second
first attempt 1
second attempt 0
inspected backoff
backoff attempt 1
