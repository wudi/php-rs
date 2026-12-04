--TEST--
array_walk visits Ev's exported fields and writes through ordinary and aliased fields
--EXTENSIONS--
ev
--FILE--
<?php
#[AllowDynamicProperties]
class QueueMonitor extends EvTimer {
    public int $visits = 2;
    public string $unused = 'ordinary';
    private string $role = 'timer';
}

$timer = new QueueMonitor(30, 2, static function (): void {}, [
    'attempt' => 1,
    'tags' => ['ready' => true],
]);
$timer->queue = 'pending';
$timer->trailer = 'keep';
unset($timer->priority);

array_walk($timer, static function (mixed &$value, string $key) use ($timer): void {
    echo str_replace("\0", '*', $key), ':', get_debug_type($value), "\n";
    if ($key === 'data') {
        $value['attempt'] = 9;
        unset($timer->unused);
    }
    if ($key === 'visits') {
        $value = 4;
    }
    if ($key === 'queue') {
        unset($timer->queue);
        $timer->completed = 'done';
    }
});
echo json_encode([$timer->data, $timer->visits, $timer->completed]), "\n";

$keys = [];
array_walk_recursive($timer, static function (mixed &$value, string $key) use (&$keys): void {
    $keys[] = str_replace("\0", '*', $key);
    if ($key === 'ready') {
        $value = false;
    }
});
echo implode(',', $keys), "\n";
var_dump($timer->data['tags']['ready']);

$shared = ['attempt' => 10];
$timer->data =& $shared;
array_walk($timer, static function (mixed &$value, string $key): void {
    if ($key === 'data') {
        $value['attempt'] = 11;
    }
});
var_dump($shared['attempt']);

$loop = new EvLoop(Ev::BACKEND_SELECT | Ev::FLAG_NOENV, ['attempt' => 20]);
array_walk_recursive($loop, static function (mixed &$value, string $key): void {
    if ($key === 'attempt') {
        $value = 21;
    }
});
var_dump($loop->data['attempt']);

$callback = static function (): void {};
$first = EvTimer::createStopped(1, 0, $callback, 1);
$second = EvTimer::createStopped(1, 0, $callback, 1);
(array) $first;
(array) $second;
try {
    array_walk($first, static function (mixed &$value, string $key) use ($first, $second): void {
        if ($key === 'data') {
            $value = 2;
            var_dump($first == $second);
            throw new RuntimeException('walk interrupted');
        }
    });
} catch (RuntimeException $error) {
    echo $error->getMessage(), "\n";
}
var_dump($first == $second);
?>
--EXPECT--
is_active:bool
data:array
is_pending:bool
priority:int
repeat:float
remaining:float
visits:int
*QueueMonitor*role:string
queue:string
trailer:string
completed:string
[{"attempt":1,"tags":{"ready":true}},4,"done"]
is_active,attempt,ready,is_pending,priority,repeat,remaining,visits,*QueueMonitor*role,trailer,completed
bool(true)
int(11)
int(20)
bool(false)
walk interrupted
bool(true)
