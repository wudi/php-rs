<?php
// requires: redis
$mode = getenv('PHP_RS_REDIS_BINARY_MODE');
if ($mode === false) {
    exit;
}

class RedisCodecRecord {
    public function __construct(private string $value) {}
    public function value(): string { return $this->value; }
}

class RedisCodecState {
    public function __construct(public array $items) {}
    public function __serialize(): array { return ['state' => $this->items]; }
    public function __unserialize(array $data): void { $this->items = $data['state']; }
}

enum RedisCodecEnum { case Item; }

$r = new Redis();
$port = getenv('PHP_RS_REDIS_PORT');
if ($port !== false) {
    $r->connect('127.0.0.1', (int) $port);
}

foreach ([Redis::SERIALIZER_IGBINARY, Redis::SERIALIZER_MSGPACK] as $serializer) {
    var_dump($r->setOption(Redis::OPT_SERIALIZER, $serializer), $r->getOption(Redis::OPT_SERIALIZER));
    $array = [['echo', 'echo'], 1 => ['01' => "A\0\xff", -2 => false, 9 => null]];
    $object = new RedisCodecRecord("object\0value");
    $data = [$array, $object, $object, new RedisCodecState(['saved']), RedisCodecEnum::Item];
    if ($mode !== 'read') {
        foreach ([null, 128, -257, PHP_INT_MIN, 1.5, "binary\0\xff", $data] as $value) {
            echo bin2hex($r->_serialize($value)), "\n";
        }
    }
    if ($port !== false && $mode !== 'read') {
        var_dump($r->set("php-rs:codec:$serializer", $data));
    }
    if ($mode === 'write') {
        continue;
    }
    $decoded = $port === false
        ? $r->_unserialize($r->_serialize($data))
        : $r->get("php-rs:codec:$serializer");
    var_dump($decoded[0] === $array, $decoded[1] === $decoded[2], $decoded[1]->value());
    var_dump($decoded[3]->items, $decoded[4] === RedisCodecEnum::Item);

    $list = ['shared'];
    $values = [$list, $list];
    echo bin2hex($r->_serialize($values)), "\n";
    $copy = $r->_unserialize($r->_serialize($values));
    $copy[0][0] = 'changed';
    var_dump($copy[0][0], $copy[1][0]);
    $aliases = [&$list, &$list];
    echo bin2hex($r->_serialize($aliases)), "\n";
    $copy = $r->_unserialize($r->_serialize($aliases));
    $copy[0][0] = 'changed';
    var_dump($copy[0][0], $copy[1][0]);

    $cycle = [];
    $cycle['cycle'] =& $cycle;
    $copy = $r->_unserialize($r->_serialize($cycle));
    $copy['cycle']['value'] = 'visited';
    var_dump($copy['cycle']['cycle']['value']);
    if ($port !== false) {
        $r->del("php-rs:codec:$serializer");
    }
}

if ($mode === 'roundtrip') {
    ini_set('igbinary.compact_strings', '0');
    echo bin2hex(igbinary_serialize(['repeat', 'repeat'])), "\n";
    var_dump(igbinary_unserialize(igbinary_serialize([1, 2])));
    ini_set('msgpack.force_f32', '1');
    echo bin2hex(msgpack_pack(1.5)), "\n";
    var_dump(msgpack_unpack(msgpack_pack([1, 2])));
}
