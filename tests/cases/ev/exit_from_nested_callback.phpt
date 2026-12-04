--TEST--
Exit from a nested Ev job releases callback-local resources before shutdown
--EXTENSIONS--
ev
--FILE--
<?php
final class JobLease {
    public function __construct(private string $label) {}
    public function __destruct() {
        echo "release $this->label\n";
    }
}

$outer = new EvLoop();
$inner = new EvLoop();
$service = new JobLease('service');
register_shutdown_function(static function (): void {
    echo "shutdown\n";
});

$waiting = $inner->timer(0, 0, static function (): void {
    echo "waiting job ran unexpectedly\n";
}, priority: Ev::MINPRI);
$stop = $inner->timer(0, 0, static function (): never {
    $lease = new JobLease('inner');
    echo "inner job requests shutdown\n";
    exit(7);
}, priority: Ev::MAXPRI);
$dispatch = $outer->timer(0, 0, static function () use ($inner): void {
    $lease = new JobLease('outer');
    echo "outer job enters inner loop\n";
    try {
        $inner->run();
    } catch (Throwable $error) {
        echo "caught an exit unexpectedly\n";
    } finally {
        echo "finally ran unexpectedly\n";
    }
    echo "inner run returned unexpectedly\n";
});
$outer->run();
echo "outer run returned unexpectedly\n";
?>
--EXPECT--
outer job enters inner loop
inner job requests shutdown
release inner
release outer
shutdown
release service
