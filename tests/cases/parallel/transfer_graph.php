<?php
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
