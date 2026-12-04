--TEST--
Ev can retry a callback after exit status conversion throws
--EXTENSIONS--
ev
--FILE--
<?php
final class StopReason {
    public function __toString(): string {
        return "worker stopped after retry\n";
    }
}

$loop = new EvLoop();
set_error_handler(static function (int $level, string $message): never {
    echo $message, "\n";
    throw new RuntimeException('exit status rejected');
});
foreach ([
    static function (): never { exit(7.5); },
    static function (): never {
        $leave = 'die';
        $leave(8.5);
    },
] as $stop) {
    $job = $loop->timer(0, 0, $stop);
    try {
        $loop->run();
    } catch (RuntimeException $error) {
        echo $error->getMessage(), "\n";
    }
}
restore_error_handler();

$job = $loop->timer(0, 0, static function (): never {
    echo "retry ran\n";
    exit(new StopReason());
});
$loop->run();
echo "worker returned unexpectedly\n";
?>
--EXPECT--
Implicit conversion from float 7.5 to int loses precision
exit status rejected
Implicit conversion from float 8.5 to int loses precision
exit status rejected
retry ran
worker stopped after retry
