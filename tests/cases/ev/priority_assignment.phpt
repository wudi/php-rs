--TEST--
Ev priority assignments check the range of raw property values
--EXTENSIONS--
ev
--SKIPIF--
<?php
if (PHP_INT_SIZE !== 8) die('skip requires 64-bit property payloads');
?>
--FILE--
<?php
$job = EvTimer::createStopped(0, 0, static function (): void {}, priority: 1);
set_error_handler(static function (int $level, string $message): bool {
    echo $message, "\n";
    return true;
});
foreach ([4.9, -4.9, '2', [], 0.0, -0.0] as $priority) {
    $job->priority = $priority;
    var_dump($job->priority);
}
restore_error_handler();
$job->priority = -1;
var_dump($job->priority);
?>
--EXPECT--
main(): Priority value must not exceed INT_MAX
int(1)
main(): Priority value must be bigger than INT_MIN
int(1)
main(): Priority value must not exceed INT_MAX
int(1)
main(): Priority value must not exceed INT_MAX
int(1)
int(0)
main(): Priority value must be bigger than INT_MIN
int(0)
int(-1)
