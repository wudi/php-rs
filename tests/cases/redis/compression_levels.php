<?php
// requires: redis
// The wire helpers work without a connection.
$redis = new Redis;
$data = str_repeat("ab\0cdef\xff", 9000);
foreach (['COMPRESSION_LZ4', 'COMPRESSION_ZSTD'] as $name) {
    if (!defined("Redis::$name")) continue;
    $redis->setOption(Redis::OPT_COMPRESSION, constant("Redis::$name"));
    echo "$name\n";
    foreach ([-1, 0, 1, 3, 9, 12, 13, 22, 23] as $level) {
        $redis->setOption(Redis::OPT_COMPRESSION_LEVEL, $level);
        foreach (['', 'abc', $data] as $plain) {
            $packed = $redis->_compress($plain);
            if ($redis->_uncompress($packed) !== $plain) echo "failed $level\n";
        }
        if ($level === 0) $default = $packed;
        if ($level === 22) $maximum = $packed;
    }
    var_dump($packed === ($name === 'COMPRESSION_LZ4' ? $default : $maximum));
    // Corrupt the length checksum or frame magic, then truncate the payload.
    foreach (["\0" . substr($packed, 1), substr($packed, 0, -1)] as $invalid) {
        try {
            $redis->_uncompress($invalid);
            echo "accepted corrupt data\n";
        } catch (RedisException $e) {
            echo $e->getMessage(), "\n";
        }
    }
}
