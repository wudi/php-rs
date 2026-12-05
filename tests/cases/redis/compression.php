<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_PORT');
if ($port === false) {
    exit;
}

$r = new Redis(['port' => (int) $port]);
$value = [str_repeat("a\0b", 200), 'number' => 123];
$mode = getenv('PHP_RS_REDIS_CODEC_MODE');

foreach (['COMPRESSION_LZF', 'COMPRESSION_LZ4', 'COMPRESSION_ZSTD'] as $constant) {
    $name = "Redis::$constant";
    if (!defined($name)) {
        continue;
    }

    $key = 'php-rs-codec:' . $constant;
    $r->setOption(Redis::OPT_SERIALIZER, Redis::SERIALIZER_PHP);
    $r->setOption(Redis::OPT_COMPRESSION, constant($name));

    echo "$constant\n";
    if ($mode !== 'read') {
        var_dump($r->set($key, $value));
    }
    if ($mode !== 'write') {
        var_dump($r->get($key) === $value);
        var_dump($r->_unpack($r->_pack($value)) === $value);
        $r->del($key);
    }
}
