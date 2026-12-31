#[cfg(feature = "ext-parallel")]
#[test]
fn hash_pipeline() {
    super::Case::new(
        "parallel/hash_pipeline.php",
        r#"<?php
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
"#,
    )
    .with_script()
    .fixture("parallel/worker.inc", super::PARALLEL_WORKER_INC.as_bytes())
    .check(
        r#"Processed 2 files
hash_pipeline.php b36bb61452b59ba705db975819b364677833bf04742f659e548c689f4946b1de
worker.inc 91f2ef59209820824ba6e0b29b6af1acde2394ba08c9c5f7cab2efa964c05f2e
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-parallel")]
#[test]
fn runtime_state() {
    super::Case::new(
        "parallel/runtime_state.php",
        r#"<?php
// requires: parallel

$runtime = new parallel\Runtime(__DIR__ . '/worker.inc');
$first = $runtime->run(static fn($job) => parallel_record($job), ['parse']);
$second = $runtime->run(static fn($job) => parallel_record($job), ['index']);
$runtime->close();
var_dump($first->value(), $second->value());

parallel\bootstrap(__DIR__ . '/worker.inc');
$automatic = parallel\run(static fn() => parallel_record('publish'));
var_dump($automatic->value());
"#,
    )
    .with_script()
    .fixture("parallel/worker.inc", super::PARALLEL_WORKER_INC.as_bytes())
    .check(
        r#"array(2) {
  [0]=>
  int(1)
  [1]=>
  string(5) "PARSE"
}
array(2) {
  [0]=>
  int(2)
  [1]=>
  string(5) "INDEX"
}
array(2) {
  [0]=>
  int(1)
  [1]=>
  string(7) "PUBLISH"
}
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-parallel")]
#[test]
fn sync_cancel() {
    super::Case::new(
        "parallel/sync_cancel.php",
        r#"<?php
// requires: parallel

$runtime = new parallel\Runtime();
$ready = parallel\Channel::make('worker-ready');
$state = new parallel\Sync(0);
$future = $runtime->run(static function () use ($ready, $state) {
    $state(function () use ($ready, $state) {
        $state->set(1);
        $ready->send(true);
        while ($state->get() < 2) {
            $state->wait();
        }
        $state->set(3);
    });
    return $state->get();
});
$ready->recv();
$state(function () use ($state) {
    $state->set(2);
    $state->notify();
});
var_dump($future->value());

$running = $runtime->run(static function () use ($ready) {
    $ready->send(true);
    while (true) {
        usleep(1000);
    }
});
$ready->recv();
var_dump($running->cancel(), $running->cancelled());
try {
    $running->value();
} catch (parallel\Future\Error\Cancelled $error) {
    echo $error->getMessage(), "\n";
}
$runtime->close();
$ready->close();

$runtime = new parallel\Runtime();
$ready = parallel\Channel::make('cpu-loop-ready');
$busy = $runtime->run(static function () use ($ready) {
    $ready->send(true);
    $counter = 0;
    while (true) {
        $counter++;
    }
});
$ready->recv();
$runtime->kill();
try {
    $busy->value();
} catch (parallel\Future\Error\Killed $error) {
    echo $error->getMessage(), "\n";
}
$ready->close();
"#,
    )
    .with_script()
    .check(
        b"int(3)\nbool(true)\nbool(true)\ncannot retrieve value\ncannot retrieve value\n",
        0,
    );
}

#[cfg(feature = "ext-parallel")]
#[test]
fn transfer_graph() {
    super::Case::new("parallel/transfer_graph.php", r#"<?php
// requires: parallel

$queue = parallel\Channel::make('object-graph', 1);
$first = (object) ['processed' => false];
$first->self = $first;
$graph = ['first' => $first, 'alias' => $first];
$graph['back'] =& $graph;

$result = (new parallel\Runtime())->run(static function (parallel\Channel $queue): array {
    $input = $queue->recv();
    $input['first']->processed = true;
    return [
        $input['first'] === $input['alias'],
        $input['first'] === $input['first']->self,
        $input['back']['alias']->processed,
    ];
}, [$queue]);

$queue->send($graph);
var_dump($result->value(), $first->processed);
$queue->close();

$runtime = new parallel\Runtime();
$aliased = $runtime->run(static fn($first, $second) => $first === $second, [$first, $first]);
var_dump($aliased->value());
$runtime->close();
"#)
        .with_script()
        .check(b"array(3) {\n  [0]=>\n  bool(true)\n  [1]=>\n  bool(true)\n  [2]=>\n  bool(true)\n}\nbool(false)\nbool(true)\n", 0);
}
