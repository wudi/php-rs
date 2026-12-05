<?php
// requires: mongodb

$uri = getenv('PHP_RS_MONGODB_URI');
if (!$uri) {
    echo "SKIP: set PHP_RS_MONGODB_URI\n";
    exit(0);
}

use MongoDB\BSON\Decimal128;
use MongoDB\BSON\ObjectId;
use MongoDB\BSON\UTCDateTime;
use MongoDB\Driver\BulkWrite;
use MongoDB\Driver\Command;
use MongoDB\Driver\Exception\BulkWriteException;
use MongoDB\Driver\Exception\CommandException;
use MongoDB\Driver\Manager;
use MongoDB\Driver\Monitoring\CommandFailedEvent;
use MongoDB\Driver\Monitoring\CommandStartedEvent;
use MongoDB\Driver\Monitoring\CommandSubscriber;
use MongoDB\Driver\Monitoring\CommandSucceededEvent;
use MongoDB\Driver\Query;
use MongoDB\Driver\ReadPreference;
use MongoDB\Driver\Server;
use MongoDB\Driver\Session;
use MongoDB\Driver\WriteConcern;

$db = 'phprs_test_' . bin2hex(random_bytes(4));
$ns = "$db.items";

// 1. APM Subscriber
class Recorder implements CommandSubscriber {
    public array $started = [];
    public array $succeeded = [];
    public array $failed = [];
    public function commandStarted(CommandStartedEvent $event): void {
        $this->started[] = $event->getCommandName();
    }
    public function commandSucceeded(CommandSucceededEvent $event): void {
        $this->succeeded[] = $event->getCommandName();
    }
    public function commandFailed(CommandFailedEvent $event): void {
        $this->failed[] = $event->getCommandName();
    }
}

$rec = new Recorder();
MongoDB\Driver\Monitoring\addSubscriber($rec);

$manager = new Manager($uri);

// 2. Ping & Server selection
$server = $manager->selectServer(new ReadPreference(ReadPreference::PRIMARY));
var_dump($server instanceof Server, $server->getPort() > 0, strlen($server->getHost()) > 0);
$pingCursor = $manager->executeCommand('admin', new Command(['ping' => 1]));
$pingRes = $pingCursor->toArray();
var_dump(count($pingRes), (int)$pingRes[0]->ok);

// 3. BulkWrite: insert, update, upsert, delete
$bulk = new BulkWrite(['ordered' => true]);
$id1 = $bulk->insert(['_id' => 1, 'name' => 'alpha', 'qty' => 10, 'price' => new Decimal128('12.50'), 'ts' => new UTCDateTime(1700000000000)]);
$id2 = $bulk->insert(['name' => 'beta', 'qty' => 20]);
$id3 = $bulk->insert(['_id' => 3, 'name' => 'gamma', 'qty' => 30]);
$bulk->update(['_id' => 1], ['$inc' => ['qty' => 5]]);
$bulk->update(['_id' => 4], ['$set' => ['name' => 'delta', 'qty' => 40]], ['upsert' => true]);
$bulk->delete(['_id' => 3], ['limit' => 1]);

$wr = $manager->executeBulkWrite($ns, $bulk, ['writeConcern' => new WriteConcern(WriteConcern::MAJORITY)]);
var_dump(
    $id1 === 1,
    $id2 instanceof ObjectId,
    $wr->isAcknowledged(),
    $wr->getInsertedCount(),
    $wr->getMatchedCount(),
    $wr->getModifiedCount(),
    $wr->getDeletedCount(),
    $wr->getUpsertedCount(),
    $wr->getUpsertedIds()[4] ?? null
);

// 4. Query + Cursor + typeMap + batchSize (getMore)
$batchBulk = new BulkWrite();
for ($i = 100; $i < 115; $i++) {
    $batchBulk->insert(['_id' => $i, 'group' => 'batch', 'n' => $i]);
}
$manager->executeBulkWrite($ns, $batchBulk);

$cursor = $manager->executeQuery($ns, new Query(['group' => 'batch'], ['sort' => ['n' => 1], 'batchSize' => 4]));
$cursor->setTypeMap(['root' => 'array', 'document' => 'array']);
$rows = [];
foreach ($cursor as $idx => $doc) {
    $rows[] = [$idx, $doc['n']];
}
var_dump(count($rows), $rows[0], $rows[14], $cursor->isDead());

// 5. Duplicate key BulkWriteException + WriteError
$dupBulk = new BulkWrite();
$dupBulk->insert(['_id' => 1, 'name' => 'dup']);
try {
    $manager->executeBulkWrite($ns, $dupBulk);
    echo "FAIL: expected BulkWriteException\n";
} catch (BulkWriteException $e) {
    $errs = $e->getWriteResult()->getWriteErrors();
    var_dump(count($errs), $errs[0]->getCode() === 11000, $errs[0]->getIndex() === 0);
}

// 6. Invalid command -> CommandException
try {
    $manager->executeCommand($db, new Command(['nonExistentCmd12345' => 1]));
    echo "FAIL: expected CommandException\n";
} catch (CommandException $e) {
    var_dump($e->getCode() > 0, (int)($e->getResultDocument()->ok ?? -1) === 0);
}

// 7. Session & Multi-document Transactions (commit + abort)
$session = $manager->startSession(['causalConsistency' => true]);
var_dump($session->getTransactionState(), $session->isInTransaction());

$session->startTransaction();
var_dump($session->isInTransaction(), $session->getTransactionState());
$txBulk = new BulkWrite();
$txBulk->insert(['_id' => 500, 'tx' => 'committed']);
$manager->executeBulkWrite($ns, $txBulk, ['session' => $session]);
$session->commitTransaction();
var_dump($session->getTransactionState(), $session->isInTransaction());

$session->startTransaction();
$txBulk2 = new BulkWrite();
$txBulk2->insert(['_id' => 501, 'tx' => 'aborted']);
$manager->executeBulkWrite($ns, $txBulk2, ['session' => $session]);
$session->abortTransaction();
var_dump($session->getTransactionState());

$txFound = $manager->executeQuery($ns, new Query(['_id' => ['$in' => [500, 501]]], ['sort' => ['_id' => 1]]))->toArray();
var_dump(count($txFound), $txFound[0]->_id, $txFound[0]->tx);
$session->endSession();

// 8. APM events captured
var_dump(in_array('ping', $rec->started, true), in_array('find', $rec->succeeded, true), in_array('nonExistentCmd12345', $rec->failed, true));
MongoDB\Driver\Monitoring\removeSubscriber($rec);

// Cleanup
$manager->executeCommand($db, new Command(['dropDatabase' => 1]));
echo "LIVE_OK\n";
