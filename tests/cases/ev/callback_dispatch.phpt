--TEST--
Ev dispatches named timer jobs through magic callback methods
--EXTENSIONS--
ev
--FILE--
<?php
class JobRouter {
    public function __call(string $job, array $arguments): void {
        printf("instance %s argc=%d\n", $job, count($arguments));
    }

    public static function __callStatic(string $job, array $arguments): void {
        printf("static %s argc=%d\n", $job, count($arguments));
    }
}

$loop = new EvLoop();
$instance = $loop->timer(0, 0, [new JobRouter(), 'flushQueue']);
$loop->run();
$static = $loop->timer(0, 0, [JobRouter::class, 'flushAll']);
$loop->run();
?>
--EXPECT--
instance flushQueue argc=0
static flushAll argc=0
