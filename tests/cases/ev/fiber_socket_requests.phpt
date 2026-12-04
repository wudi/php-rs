--TEST--
Ev resumes an independent socket request after another reactor's callback fiber is cancelled
--EXTENSIONS--
ev
--FILE--
<?php
function request(string $name): array {
    [$server, $client] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
    $loop = new EvLoop();
    $watcher = $loop->io($server, Ev::READ, static function (EvIo $watcher, int $events) use ($server, $loop, $name): void {
        printf("%s read=%d depth=%d %s", $name, $events === Ev::READ, $loop->depth, fgets($server));
        try {
            $reply = Fiber::suspend("$name waiting");
            fwrite($server, "$reply\n");
        } finally {
            $watcher->stop();
        }
    });
    $fiber = new Fiber(static function () use ($loop, $name): string {
        try {
            $loop->run();
        } catch (RuntimeException $error) {
            return "$name " . $error->getMessage();
        }
        return "$name done";
    });

    fwrite($client, "$name request\n");
    return [$fiber, $watcher, $client];
}

[$first, $firstWatcher, $firstClient] = request('export');
[$second, $secondWatcher, $secondClient] = request('import');
echo $first->start(), "\n";
echo $second->start(), "\n";

$cleanup = EvTimer::createStopped(0, 0, static function (): void {
    echo "scheduler callback\n";
});
$cleanup->invoke(Ev::CUSTOM);
$first->throw(new RuntimeException('cancelled'));
echo $first->getReturn(), "\n";

$second->resume('accepted');
echo 'reply: ', fgets($secondClient);
echo $second->getReturn(), "\n";
var_dump($firstWatcher->is_active, $secondWatcher->is_active);
fclose($firstClient);
fclose($secondClient);
?>
--EXPECTF--
export read=1 depth=1 export request
export waiting
import read=1 depth=1 import request
import waiting
scheduler callback

Warning: EvLoop::run(): Stopping event loop because of uncaught exception in the callback in %s on line %d
export cancelled
reply: accepted
import done
bool(false)
bool(false)
