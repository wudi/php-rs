<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_PORT');
if ($port === false) {
    exit;
}

$r = new Redis(['port' => (int) $port]);
var_dump($r->serverName(), $r->serverVersion() === $r->info('server')['redis_version']);
var_dump($r->command('COUNT') > 0, $r->command('INFO', 'GET')[0][0]);
var_dump($r->command('GETKEYS', 'MSET', 'a', '1', 'b', '2'));
var_dump($r->client('SETNAME', 'php-rs-admin'));
$info = $r->client('INFO');
var_dump($info['name'], $info['db'], $info['id'] === $r->client('ID'));
$clients = $r->client('LIST', ['ID' => [$info['id']]]);
var_dump(count($clients), $clients[0]['name']);
var_dump($r->client('TRACKING', true, ['NOLOOP' => true]));
var_dump($r->client('TRACKINGINFO'));
var_dump($r->client('TRACKING', false));

$user = 'php-rs-admin';
$r->acl('DELUSER', $user);
var_dump($r->acl('WHOAMI'), $r->acl('SETUSER', $user, 'on', '>test-pass', '~*', '+get'));
$rule = $r->acl('GETUSER', $user);
var_dump($rule['flags'], $rule['commands'], $r->acl('DRYRUN', $user, 'GET', 'key'));
$bad = new Redis(['port' => (int) $port]);
try {
    $bad->auth([$user, 'incorrect']);
} catch (RedisException $e) {
    var_dump(str_starts_with($e->getMessage(), 'WRONGPASS'));
}
$restricted = new Redis(['port' => (int) $port, 'auth' => [$user, 'test-pass']]);
try {
    $restricted->set('php-rs-admin', 'value');
} catch (RedisException $e) {
    var_dump(str_starts_with($e->getMessage(), 'NOPERM'));
}
var_dump($r->acl('DELUSER', $user));
var_dump($r->acl('LOG', 'RESET'), $r->acl('LOG', 1));
var_dump($r->slowlog('RESET'), $r->slowlog('LEN'), $r->slowlog('GET', 0));

$r->function('DELETE', 'php_rs_admin');
$code = "#!lua name=php_rs_admin\nredis.register_function('php_rs_admin', function(keys, args) return args[1] end)";
var_dump($r->function('LOAD', $code));
$functions = $r->function('LIST', 'LIBRARYNAME', 'php_rs_admin');
var_dump($functions[0]['library_name'], $functions[0]['functions'][0]['name']);
var_dump($r->fcall('php_rs_admin', [], ['binary' . chr(0)]));
$dump = $r->function('DUMP');
var_dump(is_string($dump) && strlen($dump) > 0);
var_dump($r->function('DELETE', 'php_rs_admin'));
var_dump($r->select(3), $r->getDBNum(), $r->watch('php-rs-admin'));
$r->multi()->set('php-rs-admin', 'queued');
var_dump($r->reset(), $r->getDBNum(), $r->getMode(), $r->get('php-rs-admin'), $r->client('GETNAME'));
var_dump($r->pubsub('NUMSUB', ['php-rs-admin']), $r->pubsub('NUMPAT'), $r->pubsub('CHANNELS', 'php-rs-admin-*'));
var_dump(is_array($r->pubsub('CHANNELS')), is_array($r->command()), is_array($r->slowlog('GET')));
var_dump(@$r->replicaof('ignored', -1), @$r->failover(['host' => 'ignored']), @$r->migrate('127.0.0.1', (int) $port, [], 0, 100));

$clusterPort = getenv('PHP_RS_REDIS_CLUSTER_PORT');
if ($clusterPort === false) {
    exit;
}
$c = new RedisCluster(null, ['127.0.0.1:' . $clusterPort], 2, 2);
$node = $c->_masters()[0];
var_dump($c->command('COUNT') > 0, $c->command('INFO', 'GET')[0][0]);
var_dump($c->config($node, 'GET', 'cluster-enabled'));
var_dump($c->pubsub($node, 'NUMSUB', 'php-rs-admin'));
var_dump($c->acl($node, 'WHOAMI'), $c->acl($node, 'GETUSER', 'default')['flags']);
var_dump($c->client($node, 'SETNAME', 'php-rs-admin'), $c->client($node, 'GETNAME'));
$clientList = array_column($c->client($node, 'LIST'), 'name');
var_dump(in_array('php-rs-admin', $clientList, true));
var_dump($c->slowlog($node, 'GET', 0));
$keys = ['{a}php-rs-admin', '{b}php-rs-admin', '{c}php-rs-admin'];
foreach ($keys as $key) {
    $c->set($key, 'x');
}
$returned = $c->keys('*php-rs-admin');
sort($returned);
var_dump($returned, $c->del($keys));
