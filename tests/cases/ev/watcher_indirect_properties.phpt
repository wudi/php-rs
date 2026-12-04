--TEST--
Ev retry watcher iteration exposes and can detach indirect property buckets
--EXTENSIONS--
ev
--FILE--
<?php
#[AllowDynamicProperties]
class QueuedRetry extends EvTimer {
    public int $attempt = 1;
    protected string $queue = 'jobs';
    public int $lastStatus;
    public string $label = 'retry' { &get { return $this->label; } }

    public function inspectQueue(): void {
        foreach ($this as $name => $value) {
            echo json_encode($name), ' ';
            var_dump($value);
            if ($name === 'attempt' && gettype($value) === 'unknown type') {
                var_dump(get_debug_type($value), (bool) $value);
                var_dump(json_encode($value), json_last_error_msg(), serialize($value));
            }
        }
    }
}

$timer = new QueuedRetry(60, 2, static function (): void {}, 'job', 1);
$timer->stop();
$timer->set(8, 2);
$timer->bucket = 'ready';
$timer->inspectQueue();

foreach ($timer as $name => &$value) {
    if ($name === 'attempt') {
        $value = gettype($value) === 'unknown type' ? 6 : 4;
    }
}
unset($value);
var_dump($timer->attempt, ((array) $timer)['attempt']);
foreach ($timer as $name => $value) {
    if ($name === 'attempt') {
        var_dump($value);
    }
}

--EXPECT--
"is_active" NULL
"data" NULL
"is_pending" NULL
"priority" NULL
"repeat" NULL
"remaining" NULL
"attempt" int(1)
"queue" string(4) "jobs"
"label" string(5) "retry"
"is_active" bool(false)
"data" string(3) "job"
"is_pending" bool(false)
"priority" int(1)
"repeat" float(2)
"remaining" float(8)
"attempt" UNKNOWN:0
string(7) "unknown"
bool(false)
bool(false)
string(21) "Type is not supported"
string(4) "i:0;"
"\u0000*\u0000queue" UNKNOWN:0
"lastStatus" UNKNOWN:0
"label" UNKNOWN:0
"bucket" string(5) "ready"
int(4)
int(6)
int(4)
int(6)
