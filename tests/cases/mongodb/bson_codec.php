<?php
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
