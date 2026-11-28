<?php
// requires: parallel

use parallel\Channel;
use parallel\Events;
use parallel\Runtime;

// Cross-connect two dedicated interpreters with an unbuffered channel.
$batch = Channel::make('hash-batch');
$producer = new Runtime();
$consumer = new Runtime();

$consume = $consumer->run(static function (Channel $batch): array {
    $results = [];
    while (($file = $batch->recv()) !== null) {
        $results[basename($file)] = hash_file('sha256', $file);
    }
    return $results;
}, [$batch]);

$produce = $producer->run(static function (array $files): int {
    $batch = Channel::open('hash-batch');
    foreach ($files as $file) {
        $batch->send($file);
    }
    $batch->send(null);
    return count($files);
}, [[__FILE__, __DIR__ . '/worker.inc']]);

$events = new Events();
$events->addFuture('producer', $produce);
$events->addFuture('consumer', $consume);
$results = [];
foreach ($events as $event) {
    $results[$event->source] = $event->value;
}
ksort($results);
echo 'Processed ', $results['producer'], " files\n";
foreach ($results['consumer'] as $name => $digest) {
    echo $name, ' ', $digest, "\n";
}

$producer->close();
$consumer->close();
$batch->close();
