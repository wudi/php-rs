<?php
// requires: redis
$hosts = getenv('PHP_RS_REDIS_ARRAY_HOSTS');
if ($hosts === false) {
    exit;
}

[$left, $right] = explode(',', $hosts);
$key = 'php-rs:rehash:string';
$list = 'php-rs:rehash:list';
$automatic = 'php-rs:rehash:automatic';
$indexKey = '__phpredis_array_index__';

foreach ([false, true] as $indexed) {
    $old = new RedisArray([$left], ['index' => $indexed]);
    $current = new RedisArray([$right], ['previous' => [$left], 'index' => $indexed]);
    $source = $old->_instance($left);
    $target = $current->_instance($right);
    $source->del($key, $list, $automatic, $indexKey);
    $target->del($key, $list, $automatic, $indexKey);

    $old->mset([$key => "a\0b", $automatic => 'auto']);
    $old->expire($key, 120);
    $old->rPush($list, "first\0", 'second');
    $old->rPush($list, 'third');
    var_dump($old->del($automatic), $old->exists($automatic));
    if ($indexed) {
        $keys = $source->sMembers($indexKey);
        sort($keys);
        var_dump($keys);
    }

    var_dump($current->get($key), $current->lRange($list, 0, -1));
    var_dump($target->exists($key), $source->exists($key));
    $progress = [];
    var_dump($current->_rehash(static function (string $node, int $count) use (&$progress, $left): void {
        $progress[] = [$node === $left, $count];
    }));
    $ttl = $target->ttl($key);
    var_dump($progress, $ttl > 0 && $ttl <= 120);
    var_dump($target->get($key), $target->lRange($list, 0, -1), $source->exists($key, $list));

    $old->set($automatic, 'auto');
    $auto = new RedisArray([$right], ['previous' => [$left], 'index' => $indexed, 'autorehash' => true]);
    var_dump($auto->get($automatic), $target->get($automatic), $source->exists($automatic));
    $source->del($key, $list, $automatic, $indexKey);
    $target->del($key, $list, $automatic, $indexKey);
}
