<?php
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
