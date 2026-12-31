#[cfg(feature = "ext-mongodb")]
#[test]
fn bson_codec() {
    super::Case::new("mongodb/bson_codec.php", r#"<?php
// requires: mongodb

use MongoDB\BSON\Document;
use MongoDB\BSON\ObjectId;
use MongoDB\BSON\PackedArray;
use MongoDB\BSON\Persistable;
use MongoDB\BSON\Serializable;
use MongoDB\BSON\Unserializable;
use MongoDB\Driver\Exception\UnexpectedValueException;
use function MongoDB\BSON\fromJSON;
use function MongoDB\BSON\fromPHP;
use function MongoDB\BSON\toCanonicalExtendedJSON;
use function MongoDB\BSON\toPHP;
use function MongoDB\BSON\toRelaxedExtendedJSON;

$oid = new ObjectId('507f1f77bcf86cd799439011');
$raw = fromPHP([
    '_id' => $oid,
    'str' => 'hello',
    'int' => 42,
    'float' => 3.5,
    'bool' => true,
    'null' => null,
    'list' => [10, 20, 30],
    'map' => ['a' => 'b'],
]);

echo toCanonicalExtendedJSON($raw), "\n";
echo toRelaxedExtendedJSON($raw), "\n";

$roundtrip = fromJSON(toCanonicalExtendedJSON($raw));
var_dump($roundtrip === $raw);

$decoded = toPHP($raw, ['root' => 'array', 'document' => 'array']);
var_dump($decoded['str'], $decoded['int'], $decoded['list'], $decoded['map']['a']);

$doc = Document::fromPHP(['x' => 1, 'y' => ['z' => 2]]);
var_dump($doc->has('x'), $doc->has('missing'), $doc->get('x'));
foreach ($doc as $k => $v) {
    echo "iter:$k=", is_object($v) ? get_class($v) : $v, "\n";
}

$pa = PackedArray::fromPHP([10, 20, 30]);
var_dump($pa->get(1), $pa->toPHP());

class CustomPersistable implements Persistable {
    public string $name = '';
    public function __construct(string $name = '') { $this->name = $name; }
    public function bsonSerialize(): array { return ['name' => $this->name]; }
    public function bsonUnserialize(array $data): void { $this->name = $data['name']; }
}

$p = new CustomPersistable('alice');
$pRaw = fromPHP($p);
$pBack = toPHP($pRaw);
var_dump($pBack instanceof CustomPersistable, $pBack->name);

class CustomSer implements Serializable {
    public function bsonSerialize(): array { return ['v' => 99]; }
}
class CustomUnSer implements Unserializable {
    public int $v = 0;
    public function bsonUnserialize(array $data): void { $this->v = $data['v']; }
}
$u = toPHP(fromPHP(new CustomSer()), ['root' => CustomUnSer::class]);
var_dump($u instanceof CustomUnSer, $u->v);

try {
    fromPHP(["bad\0key" => 1]);
    echo "FAIL\n";
} catch (UnexpectedValueException $e) {
    echo "nul key rejected\n";
}
"#)
        .check(r#"
Deprecated: Function MongoDB\BSON\fromPHP() is deprecated in Standard input code on line 18

Deprecated: Function MongoDB\BSON\toCanonicalExtendedJSON() is deprecated in Standard input code on line 29
{ "_id" : { "$oid" : "507f1f77bcf86cd799439011" }, "str" : "hello", "int" : { "$numberInt" : "42" }, "float" : { "$numberDouble" : "3.5" }, "bool" : true, "null" : null, "list" : [ { "$numberInt" : "10" }, { "$numberInt" : "20" }, { "$numberInt" : "30" } ], "map" : { "a" : "b" } }

Deprecated: Function MongoDB\BSON\toRelaxedExtendedJSON() is deprecated in Standard input code on line 30
{ "_id" : { "$oid" : "507f1f77bcf86cd799439011" }, "str" : "hello", "int" : 42, "float" : 3.5, "bool" : true, "null" : null, "list" : [ 10, 20, 30 ], "map" : { "a" : "b" } }

Deprecated: Function MongoDB\BSON\toCanonicalExtendedJSON() is deprecated in Standard input code on line 32

Deprecated: Function MongoDB\BSON\fromJSON() is deprecated in Standard input code on line 32
bool(true)

Deprecated: Function MongoDB\BSON\toPHP() is deprecated in Standard input code on line 35
string(5) "hello"
int(42)
array(3) {
  [0]=>
  int(10)
  [1]=>
  int(20)
  [2]=>
  int(30)
}
string(1) "b"
bool(true)
bool(false)
int(1)
iter:x=1
iter:y=MongoDB\BSON\Document
int(20)
array(3) {
  [0]=>
  int(10)
  [1]=>
  int(20)
  [2]=>
  int(30)
}

Deprecated: Function MongoDB\BSON\fromPHP() is deprecated in Standard input code on line 55

Deprecated: Function MongoDB\BSON\toPHP() is deprecated in Standard input code on line 56
bool(true)
string(5) "alice"

Deprecated: Function MongoDB\BSON\fromPHP() is deprecated in Standard input code on line 66

Deprecated: Function MongoDB\BSON\toPHP() is deprecated in Standard input code on line 66
bool(true)
int(99)

Deprecated: Function MongoDB\BSON\fromPHP() is deprecated in Standard input code on line 70
nul key rejected
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-mongodb")]
#[test]
fn bson_types() {
    super::Case::new("mongodb/bson_types.php", r#"<?php
// requires: mongodb

use MongoDB\BSON\Binary;
use MongoDB\BSON\Decimal128;
use MongoDB\BSON\Int64;
use MongoDB\BSON\Javascript;
use MongoDB\BSON\MaxKey;
use MongoDB\BSON\MinKey;
use MongoDB\BSON\ObjectId;
use MongoDB\BSON\Regex;
use MongoDB\BSON\Timestamp;
use MongoDB\BSON\UTCDateTime;
use MongoDB\Driver\Exception\InvalidArgumentException;

$oid1 = new ObjectId('507f1f77bcf86cd799439011');
$oid2 = new ObjectId('507f1f77bcf86cd799439011');
$oid3 = new ObjectId('507f1f77bcf86cd799439012');
var_dump((string)$oid1, $oid1->getTimestamp(), $oid1 == $oid2, $oid1 < $oid3);
var_dump(json_encode($oid1));
var_dump(unserialize(serialize($oid1)) == $oid1);
var_dump((clone $oid1) == $oid1);

try {
    new ObjectId('invalid');
    echo "FAIL\n";
} catch (InvalidArgumentException $e) {
    echo "oid invalid caught\n";
}

$dt = new UTCDateTime(1700000000123);
var_dump((string)$dt, $dt->toDateTime()->format('Y-m-d H:i:s.v'), $dt->toDateTimeImmutable()->format('Y-m-d H:i:s.v'));
$dtFromPhp = new UTCDateTime($dt->toDateTimeImmutable());
var_dump($dt == $dtFromPhp, json_encode($dt));
var_dump(unserialize(serialize($dt)) == $dt);

$dec = new Decimal128('1234.5678');
var_dump((string)$dec, json_encode($dec), unserialize(serialize($dec)) == $dec);

$i64 = new Int64('9223372036854775807');
var_dump((string)$i64, json_encode($i64), unserialize(serialize($i64)) == $i64);

$bin = new Binary("abc\x00def", Binary::TYPE_GENERIC);
var_dump(bin2hex($bin->getData()), $bin->getType(), json_encode($bin));
var_dump(unserialize(serialize($bin)) == $bin);

$re = new Regex('^foo', 'im');
var_dump($re->getPattern(), $re->getFlags(), (string)$re, json_encode($re));
var_dump(unserialize(serialize($re)) == $re);

$ts = new Timestamp(12, 1700000000);
var_dump($ts->getIncrement(), $ts->getTimestamp(), (string)$ts, json_encode($ts));
var_dump(unserialize(serialize($ts)) == $ts);

$js = new Javascript('function() { return x; }', ['x' => 42]);
var_dump($js->getCode(), $js->getScope()->x, (string)$js);
var_dump(unserialize(serialize($js)) == $js);

$min = new MinKey();
$max = new MaxKey();
var_dump(json_encode($min), json_encode($max), $min == new MinKey(), $max == new MaxKey());
"#)
        .check(r#"string(24) "507f1f77bcf86cd799439011"
int(1350508407)
bool(true)
bool(true)
string(35) "{"$oid":"507f1f77bcf86cd799439011"}"
bool(true)
bool(true)
oid invalid caught
string(13) "1700000000123"
string(23) "2023-11-14 22:13:20.123"
string(23) "2023-11-14 22:13:20.123"
bool(true)
string(41) "{"$date":{"$numberLong":"1700000000123"}}"
bool(true)
string(9) "1234.5678"
string(30) "{"$numberDecimal":"1234.5678"}"
bool(true)
string(19) "9223372036854775807"
string(37) "{"$numberLong":"9223372036854775807"}"
bool(true)
string(14) "61626300646566"
int(0)
string(39) "{"$binary":"YWJjAGRlZg==","$type":"00"}"
bool(true)
string(4) "^foo"
string(2) "im"
string(8) "/^foo/im"
string(33) "{"$regex":"^foo","$options":"im"}"
bool(true)
int(12)
int(1700000000)
string(15) "[12:1700000000]"
string(38) "{"$timestamp":{"t":1700000000,"i":12}}"
bool(true)
string(24) "function() { return x; }"
int(42)
string(24) "function() { return x; }"
bool(true)
string(13) "{"$minKey":1}"
string(13) "{"$maxKey":1}"
bool(true)
bool(true)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-mongodb")]
#[test]
fn driver_options() {
    super::Case::new("mongodb/driver_options.php", r#"<?php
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
"#)
        .check(r#"
Warning: Attempt to read property "dc" on array in Standard input code on line 19
string(18) "secondaryPreferred"
int(120)
NULL
bool(true)
string(8) "majority"
bool(false)
bool(true)
string(8) "majority"
int(5000)
bool(true)
bool(false)
string(1) "1"
bool(true)
bool(true)
bool(true)
bool(true)
int(3)
string(18) "secondaryPreferred"
string(8) "majority"
string(8) "majority"
invalid uri caught
monitoring ok
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-mongodb")]
#[ignore = "requires isolated PHP_RS_MONGODB_URI"]
#[test]
fn live_crud_tx_apm() {
    std::env::var("PHP_RS_MONGODB_URI").expect("isolated service fixture");
    super::Case::new("mongodb/live_crud_tx_apm.php", r#"<?php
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
"#)
        .check(r#"bool(true)
bool(true)
bool(true)
int(1)
int(1)
bool(true)
bool(true)
bool(true)
int(3)
int(1)
int(1)
int(1)
int(1)
int(4)
int(15)
array(2) {
  [0]=>
  int(0)
  [1]=>
  int(100)
}
array(2) {
  [0]=>
  int(14)
  [1]=>
  int(114)
}
bool(true)
int(1)
bool(true)
bool(true)
bool(true)
bool(true)
string(4) "none"
bool(false)
bool(true)
string(8) "starting"
string(9) "committed"
bool(false)
string(7) "aborted"
int(1)
int(500)
string(9) "committed"
bool(true)
bool(true)
bool(true)
LIVE_OK
"#.as_bytes(), 0);
}
