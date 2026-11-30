<?php
// requires: parallel

$runtime = new parallel\Runtime(__DIR__ . '/worker.inc');
$first = $runtime->run(static fn($job) => parallel_record($job), ['parse']);
$second = $runtime->run(static fn($job) => parallel_record($job), ['index']);
$runtime->close();
var_dump($first->value(), $second->value());

parallel\bootstrap(__DIR__ . '/worker.inc');
$automatic = parallel\run(static fn() => parallel_record('publish'));
var_dump($automatic->value());
