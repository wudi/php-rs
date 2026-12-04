--TEST--
EvStat reports previous and current file metadata after a log append
--EXTENSIONS--
ev
--FILE--
<?php
$file = tempnam(sys_get_temp_dir(), 'ev-stat-');
try {
    file_put_contents($file, "ready\n");
    $loop = new EvLoop();
    $deadline = $loop->timer(3., 0., static function () use ($loop) {
        echo "deadline expired\n";
        $loop->stop();
    });
    $watcher = $loop->stat($file, .1, static function ($watcher, $events) use ($deadline) {
        $before = $watcher->prev();
        $after = $watcher->attr();
        printf("%d -> %d event=%d\n", $before['size'], $after['size'], $events);
        printf("previous rdev=%d blksize=%d\n", $before['rdev'], $before['blksize']);
        printf("current rdev=%d blksize=%d\n", $after['rdev'], $after['blksize']);
        $watcher->stop();
        $deadline->stop();
    });
    $append = $loop->timer(.02, 0., static function () use ($file) {
        file_put_contents($file, "rotated\n", FILE_APPEND);
    });
    printf("initial=%d\n", $watcher->attr()['size']);
    $loop->run();
} finally {
    unlink($file);
}
?>
--EXPECT--
initial=6
6 -> 14 event=4096
previous rdev=-1 blksize=-1
current rdev=-1 blksize=-1
