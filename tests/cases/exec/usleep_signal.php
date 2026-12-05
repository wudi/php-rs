<?php
// requires: pcntl
pcntl_async_signals(true);
pcntl_signal(SIGALRM, static fn () => throw new RuntimeException('interrupted'));
pcntl_alarm(1);
$start = hrtime(true);
try {
    usleep(5_000_000);
} catch (RuntimeException $error) {
    echo $error->getMessage(), "\n";
    var_dump(hrtime(true) - $start < 3_000_000_000);
} finally {
    pcntl_alarm(0);
}
