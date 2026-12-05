<?php
// requires: mongodb

use MongoDB\Driver\BulkWrite;
use MongoDB\Driver\Command;
use MongoDB\Driver\Exception\InvalidArgumentException;
use MongoDB\Driver\Manager;
use MongoDB\Driver\Monitoring\CommandFailedEvent;
use MongoDB\Driver\Monitoring\CommandStartedEvent;
use MongoDB\Driver\Monitoring\CommandSubscriber;
use MongoDB\Driver\Monitoring\CommandSucceededEvent;
use MongoDB\Driver\Query;
use MongoDB\Driver\ReadConcern;
use MongoDB\Driver\ReadPreference;
use MongoDB\Driver\ServerApi;
use MongoDB\Driver\WriteConcern;

$rp = new ReadPreference(ReadPreference::SECONDARY_PREFERRED, [['dc' => 'ny']], ['maxStalenessSeconds' => 120]);
var_dump($rp->getModeString(), $rp->getMaxStalenessSeconds(), $rp->getTagSets()[0]->dc);
var_dump($rp == new ReadPreference(ReadPreference::SECONDARY_PREFERRED, [['dc' => 'ny']], ['maxStalenessSeconds' => 120]));

$rc = new ReadConcern(ReadConcern::MAJORITY);
var_dump($rc->getLevel(), $rc->isDefault(), (new ReadConcern())->isDefault());

$wc = new WriteConcern(WriteConcern::MAJORITY, 5000, true);
var_dump($wc->getW(), $wc->getWtimeout(), $wc->getJournal(), $wc->isDefault());

$api = new ServerApi(ServerApi::V1, true, false);
var_dump($api->bsonSerialize()->version, $api->bsonSerialize()->strict);

$cmd = new Command(['ping' => 1], ['maxAwaitTimeMS' => 100]);
$query = new Query(['x' => ['$gt' => 1]], ['limit' => 5, 'sort' => ['x' => -1]]);
var_dump($cmd instanceof Command, $query instanceof Query);

$bulk = new BulkWrite(['ordered' => false]);
$id = $bulk->insert(['a' => 1]);
$bulk->update(['a' => 1], ['$set' => ['b' => 2]]);
$bulk->delete(['a' => 1], ['limit' => 1]);
var_dump($id instanceof MongoDB\BSON\ObjectId, count($bulk));

$m = new Manager(
    'mongodb://127.0.0.1:27017/',
    ['readPreference' => 'secondaryPreferred', 'w' => 'majority', 'readConcernLevel' => 'majority'],
    ['serverApi' => $api]
);
var_dump(
    $m->getReadPreference()->getModeString(),
    $m->getWriteConcern()->getW(),
    $m->getReadConcern()->getLevel()
);

try {
    new Manager('not-a-valid-uri');
    echo "FAIL\n";
} catch (InvalidArgumentException $e) {
    echo "invalid uri caught\n";
}

class TestSub implements CommandSubscriber {
    public function commandStarted(CommandStartedEvent $event): void {}
    public function commandSucceeded(CommandSucceededEvent $event): void {}
    public function commandFailed(CommandFailedEvent $event): void {}
}
$sub = new TestSub();
MongoDB\Driver\Monitoring\addSubscriber($sub);
MongoDB\Driver\Monitoring\removeSubscriber($sub);
echo "monitoring ok\n";
