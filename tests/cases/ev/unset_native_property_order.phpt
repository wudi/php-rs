--TEST--
Ev preserves declared field order when exporting timers and loops after unset
--EXTENSIONS--
ev
--FILE--
<?php
#[AllowDynamicProperties]
class QueueTimer extends EvTimer {
    public string $queue = 'retry';
    public int $unassigned;
}

function exportFields(object $object): void {
    $iteration = [];
    foreach ($object as $key => $value) {
        $iteration[] = $key;
    }
    $serialized = (array) unserialize(serialize($object), ['allowed_classes' => false]);
    unset($serialized['__PHP_Incomplete_Class_Name']);
    foreach ([
        'foreach' => $iteration,
        'cast' => array_keys((array) $object),
        'vars' => array_keys(get_object_vars($object)),
        'serialize' => array_keys($serialized),
    ] as $format => $fields) {
        echo $format, ' ', implode(',', $fields), "\n";
    }
}

$timer = new QueueTimer(30, 0, static function (): void {}, 'job');
$timer->label = 'ready';
unset($timer->is_active, $timer->priority, $timer->remaining);
exportFields($timer);
var_dump($timer->is_active, $timer->priority);

$loop = new EvLoop(Ev::BACKEND_SELECT | Ev::FLAG_NOENV, 'retry');
(array) $loop;
unset($loop->backend, $loop->iteration, $loop->data);
exportFields($loop);
var_dump($loop->backend() === Ev::BACKEND_SELECT, $loop->data);
?>
--EXPECT--
foreach is_active,data,is_pending,priority,repeat,remaining,queue,label
cast is_active,data,is_pending,priority,repeat,remaining,queue,label
vars is_active,data,is_pending,priority,repeat,remaining,queue,label
serialize is_active,data,is_pending,priority,repeat,remaining,queue,label
bool(true)
int(0)
foreach data,backend,is_default_loop,iteration,pending,io_interval,timeout_interval,depth
cast data,backend,is_default_loop,iteration,pending,io_interval,timeout_interval,depth
vars data,backend,is_default_loop,iteration,pending,io_interval,timeout_interval,depth
serialize data,backend,is_default_loop,iteration,pending,io_interval,timeout_interval,depth
bool(true)
string(5) "retry"
