<?php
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
