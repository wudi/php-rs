--TEST--
Ev retry watcher casts an indirect iteration value using the live property type
--EXTENSIONS--
ev
--SKIPIF--
<?php
if (PHP_OS_FAMILY !== 'Darwin') die('skip requires the Darwin reference behavior for indirect casts');
?>
--FILE--
<?php
class StatusRetry extends EvTimer {
    public $status = 3;
    public string $label { get => 'retry'; }
}
$timer = new StatusRetry(60, 2, static function (): void {});
$timer->stop();
foreach ($timer as $name => $value) {
    if ($name === 'status' && gettype($value) === 'unknown type') {
        var_dump((int) $value);
        $timer->status = 'pending';
        var_dump((int) $value, (string) $value);
        $timer->status = str_repeat('job', 2);
        var_dump((int) $value);
    }
}
--EXPECT--
int(4)
int(6)
string(14) "Resource id #6"
int(262)
