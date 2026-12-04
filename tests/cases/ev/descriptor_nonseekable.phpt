--TEST--
EvIo socket streams preserve read-ahead after unsupported seeks and can skip bytes forwards
--EXTENSIONS--
ev
--FILE--
<?php
[$reader, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$loop = new EvLoop();
$watcher = $loop->io($reader, Ev::READ, static function (EvIo $watcher, int $events) use ($peer): void {
    echo "event=$events\n";
    $view = $watcher->fd;
    stream_set_blocking($view, false);
    set_error_handler(static function (int $level, string $message) use ($view): bool {
        printf("%s (seekable=%d)\n", $message, stream_get_meta_data($view)['seekable']);
        return true;
    });
    var_dump(stream_get_meta_data($view)['seekable'], ftell($view));
    var_dump(fgets($view, 5), ftell($view));
    var_dump(rewind($view), fseek($view, -1, SEEK_CUR), ftell($view));
    $dest = fopen('php://memory', 'w+');
    var_dump(stream_get_contents($view, 1, 0), stream_copy_to_stream($view, $dest, 1, 1));
    fclose($dest);
    var_dump(fseek($view, 1, SEEK_CUR), fgets($view));

    fwrite($peer, "xxnext\n");
    var_dump(stream_get_contents($view, 5, ftell($view) + 2), stream_get_meta_data($view)['seekable']);
    fwrite($peer, "xxok\n");
    var_dump(fseek($view, 2, SEEK_CUR), fgets($view));
    restore_error_handler();
    fclose($view);
    $watcher->stop();
});
fwrite($peer, "HEAD:body\n");
$loop->run(Ev::RUN_NOWAIT);
fclose($reader);
fclose($peer);
?>
--EXPECT--
event=1
bool(false)
bool(false)
string(4) "HEAD"
int(3)
rewind(): Stream does not support seeking (seekable=0)
fseek(): Stream does not support seeking (seekable=0)
bool(false)
int(-1)
int(3)
stream_get_contents(): Stream does not support seeking (seekable=0)
stream_get_contents(): Failed to seek to position 0 in the stream (seekable=0)
stream_copy_to_stream(): Stream does not support seeking (seekable=0)
stream_copy_to_stream(): Failed to seek to position 1 in the stream (seekable=0)
bool(false)
bool(false)
int(0)
string(5) "body
"
string(5) "next
"
bool(false)
int(0)
string(3) "ok
"
