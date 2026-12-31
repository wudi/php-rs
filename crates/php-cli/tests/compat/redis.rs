#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_CLUSTER_PORT, PHP_RS_REDIS_PORT"]
#[test]
fn admin() {
    std::env::var("PHP_RS_REDIS_CLUSTER_PORT").expect("isolated service fixture");
    std::env::var("PHP_RS_REDIS_PORT").expect("isolated service fixture");
    super::Case::new("redis/admin.php", r##"<?php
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
"##)
        .check(b"string(5) \"redis\"\nbool(true)\nbool(true)\nstring(3) \"get\"\narray(2) {\n  [0]=>\n  string(1) \"a\"\n  [1]=>\n  string(1) \"b\"\n}\nbool(true)\nstring(12) \"php-rs-admin\"\nint(0)\nbool(true)\nint(1)\nstring(12) \"php-rs-admin\"\nbool(true)\narray(3) {\n  [\"flags\"]=>\n  array(2) {\n    [0]=>\n    string(2) \"on\"\n    [1]=>\n    string(6) \"noloop\"\n  }\n  [\"redirect\"]=>\n  int(0)\n  [\"prefixes\"]=>\n  array(0) {\n  }\n}\nbool(true)\nstring(7) \"default\"\nbool(true)\narray(2) {\n  [0]=>\n  string(2) \"on\"\n  [1]=>\n  string(16) \"sanitize-payload\"\n}\nstring(10) \"-@all +get\"\nbool(true)\nbool(true)\nbool(true)\nint(1)\nbool(true)\narray(0) {\n}\nbool(true)\nint(0)\narray(0) {\n}\nstring(12) \"php_rs_admin\"\nstring(12) \"php_rs_admin\"\nstring(12) \"php_rs_admin\"\nstring(7) \"binary\0\"\nbool(true)\nbool(true)\nbool(true)\nint(3)\nbool(true)\nbool(true)\nint(0)\nint(0)\nbool(false)\nbool(false)\narray(1) {\n  [\"php-rs-admin\"]=>\n  int(0)\n}\nint(0)\narray(0) {\n}\nbool(true)\nbool(true)\nbool(true)\nbool(false)\nbool(false)\nbool(false)\nbool(true)\nstring(3) \"get\"\narray(2) {\n  [0]=>\n  string(15) \"cluster-enabled\"\n  [1]=>\n  string(3) \"yes\"\n}\narray(2) {\n  [0]=>\n  string(12) \"php-rs-admin\"\n  [1]=>\n  int(0)\n}\nstring(7) \"default\"\narray(3) {\n  [0]=>\n  string(2) \"on\"\n  [1]=>\n  string(6) \"nopass\"\n  [2]=>\n  string(16) \"sanitize-payload\"\n}\nbool(true)\nstring(12) \"php-rs-admin\"\nbool(true)\narray(0) {\n}\narray(3) {\n  [0]=>\n  string(15) \"{a}php-rs-admin\"\n  [1]=>\n  string(15) \"{b}php-rs-admin\"\n  [2]=>\n  string(15) \"{c}php-rs-admin\"\n}\nint(3)\n", 0);
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_ARRAY_HOSTS"]
#[test]
fn array() {
    std::env::var("PHP_RS_REDIS_ARRAY_HOSTS").expect("isolated service fixture");
    super::Case::new("redis/array.php", r#"<?php
// requires: redis
$hosts = getenv('PHP_RS_REDIS_ARRAY_HOSTS');
if ($hosts === false) {
    exit;
}

$hosts = explode(',', $hosts);
$r = new RedisArray($hosts);
$ping = $r->ping();
var_dump($r->_hosts() === $hosts, array_keys($ping) === $hosts, array_values($ping));
var_dump($r->_target('php-rs:{shared}:1') === $r->_target('php-rs:{shared}:2'));
var_dump($r->_instance($hosts[0]) instanceof Redis);
var_dump($r->mset(['php-rs:one' => 'one', 'php-rs:two' => "t\0wo"]));
var_dump($r->mget(['php-rs:two', 'php-rs:missing', 'php-rs:one']));
var_dump($r->get('php-rs:one'), $r->set('php-rs:one', 'new'));
var_dump($r->del(['php-rs:one', 'php-rs:two']));

$first = 'php-rs:{shard-array}:first';
$second = 'php-rs:{shard-array}:second';
$host = $r->_target($first);
var_dump($r->multi($host)->mset([$first => 'first', $second => 'second'])->exec());
var_dump($r->multi($host)->mget([$second, $first])->del($first, $second)->exec());
var_dump($r->multi($host)->set($first, 'discarded')->discard(), $r->get($first));
var_dump($r->multi($host)->unwatch(), $r->discard());
var_dump($r->exec(), $r->discard());
var_dump($r->mget([]), $r->mset([]), $r->del([]));

ini_set('redis.arrays.names', 'php_rs');
ini_set('redis.arrays.hosts', http_build_query(['php_rs' => $hosts]));
ini_set('redis.arrays.readtimeout', 'php_rs=0.5');
ini_set('redis.arrays.retryinterval', 'php_rs=3');
$named = new RedisArray('php_rs');
$node = $named->_instance($hosts[0]);
var_dump($named->_hosts() === $hosts, $node->getReadTimeout(), $node->getOption(Redis::OPT_BACKOFF_BASE));
"#)
        .check(b"bool(true)\nbool(true)\narray(2) {\n  [0]=>\n  bool(true)\n  [1]=>\n  bool(true)\n}\nbool(true)\nbool(true)\nbool(true)\narray(3) {\n  [0]=>\n  string(4) \"t\0wo\"\n  [1]=>\n  bool(false)\n  [2]=>\n  string(3) \"one\"\n}\nstring(3) \"one\"\nbool(true)\nint(2)\narray(1) {\n  [0]=>\n  bool(true)\n}\narray(2) {\n  [0]=>\n  array(2) {\n    [0]=>\n    string(6) \"second\"\n    [1]=>\n    string(5) \"first\"\n  }\n  [1]=>\n  int(2)\n}\nNULL\nbool(false)\nNULL\nNULL\nbool(false)\nbool(false)\nbool(false)\nbool(false)\nbool(false)\nbool(true)\nfloat(0.5)\nint(3)\n", 0);
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_ARRAY_HOSTS"]
#[test]
fn array_rehash() {
    std::env::var("PHP_RS_REDIS_ARRAY_HOSTS").expect("isolated service fixture");
    super::Case::new("redis/array_rehash.php", r#"<?php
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
"#)
        .check(b"int(1)\nint(0)\nstring(3) \"a\0b\"\narray(3) {\n  [0]=>\n  string(6) \"first\0\"\n  [1]=>\n  string(6) \"second\"\n  [2]=>\n  string(5) \"third\"\n}\nint(0)\nint(1)\nNULL\narray(1) {\n  [0]=>\n  array(2) {\n    [0]=>\n    bool(true)\n    [1]=>\n    int(2)\n  }\n}\nbool(true)\nstring(3) \"a\0b\"\narray(3) {\n  [0]=>\n  string(6) \"first\0\"\n  [1]=>\n  string(6) \"second\"\n  [2]=>\n  string(5) \"third\"\n}\nint(0)\nstring(4) \"auto\"\nstring(4) \"auto\"\nint(0)\nint(1)\nint(0)\narray(2) {\n  [0]=>\n  string(18) \"php-rs:rehash:list\"\n  [1]=>\n  string(20) \"php-rs:rehash:string\"\n}\nstring(3) \"a\0b\"\narray(3) {\n  [0]=>\n  string(6) \"first\0\"\n  [1]=>\n  string(6) \"second\"\n  [2]=>\n  string(5) \"third\"\n}\nint(0)\nint(1)\nNULL\narray(1) {\n  [0]=>\n  array(2) {\n    [0]=>\n    bool(true)\n    [1]=>\n    int(2)\n  }\n}\nbool(true)\nstring(3) \"a\0b\"\narray(3) {\n  [0]=>\n  string(6) \"first\0\"\n  [1]=>\n  string(6) \"second\"\n  [2]=>\n  string(5) \"third\"\n}\nint(0)\nstring(4) \"auto\"\nstring(4) \"auto\"\nint(0)\n", 0);
}

#[cfg(all(feature = "ext-redis-igbinary", feature = "ext-redis-msgpack"))]
#[ignore = "requires isolated PHP_RS_REDIS_PORT"]
#[test]
fn binary_serializers() {
    std::env::var("PHP_RS_REDIS_PORT").expect("isolated service fixture");
    super::Case::new("redis/binary_serializers.php", r#"<?php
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
"#)
        .env("PHP_RS_REDIS_BINARY_MODE", "roundtrip")
        .check(b"bool(true)\nint(2)\n0000000200\n000000020680\n00000002090101\n00000002218000000000000000\n000000020c3ff8000000000000\n00000002110862696e61727900ff\n0000000214050600140206001402060011046563686f06010e00060114031102303111034100ff070204060900060117105265646973436f6465635265636f726414011117005265646973436f6465635265636f72640076616c7565110c6f626a6563740076616c7565060222040603170f5265646973436f646563537461746514011105737461746514010600110573617665640604170e5265646973436f646563456e756d2711044974656d\nbool(true)\nbool(true)\nbool(true)\nstring(12) \"object\0value\"\narray(1) {\n  [0]=>\n  string(5) \"saved\"\n}\nbool(true)\n000000021402060014010600110673686172656406010101\nstring(7) \"changed\"\nstring(6) \"shared\"\n0000000214020600251401060011067368617265640601250101\nstring(7) \"changed\"\nstring(7) \"changed\"\nstring(7) \"visited\"\nbool(true)\nint(3)\nc0\ncc80\nd1feff\nd38000000000000000\ncb3ff8000000000000\na862696e61727900ff\n959292a46563686fa46563686f83a23031a34100fffec209c082c0b05265646973436f6465635265636f7264b7005265646973436f6465635265636f72640076616c7565ac6f626a6563740076616c756582c004000582c0af5265646973436f6465635374617465c081a5737461746591a5736176656482c006ae5265646973436f646563456e756da44974656d\nbool(true)\nbool(true)\nbool(true)\nstring(12) \"object\0value\"\narray(1) {\n  [0]=>\n  string(5) \"saved\"\n}\nbool(true)\n9291a673686172656491a6736861726564\nstring(7) \"changed\"\nstring(6) \"shared\"\n9282c00100a673686172656482c0020002\nstring(7) \"changed\"\nstring(7) \"changed\"\nstring(7) \"visited\"\n0000000214020600110672657065617406011106726570656174\narray(2) {\n  [0]=>\n  int(1)\n  [1]=>\n  int(2)\n}\nca3fc00000\narray(2) {\n  [0]=>\n  int(1)\n  [1]=>\n  int(2)\n}\n", 0);
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_CLUSTER_PORT, PHP_RS_REDIS_PORT"]
#[test]
fn blocking_pop() {
    std::env::var("PHP_RS_REDIS_CLUSTER_PORT").expect("isolated service fixture");
    std::env::var("PHP_RS_REDIS_PORT").expect("isolated service fixture");
    super::Case::new("redis/blocking_pop.php", r#"<?php
// requires: redis
function exercisePop(Redis|RedisCluster $r): void {
    $r->setOption(Redis::OPT_PREFIX, 'php-rs:');
    $r->setOption(Redis::OPT_SERIALIZER, Redis::SERIALIZER_PHP);
    $list = '{pops}:list';
    $destination = '{pops}:destination';
    $sorted = '{pops}:sorted';
    $r->del($list, $destination, $sorted);

    $r->rpush($list, ['binary' => "a\0b"], 'needle', 'tail', 'needle');
    var_dump($r->lpos($list, 'needle'), $r->lpos($list, 'needle', ['COUNT' => 0]));
    var_dump($r->lpos($list, 'needle', ['RANK' => -1, 'MAXLEN' => 1]));
    var_dump($r->blpop([$destination, $list], 0.1));
    var_dump($r->brpoplpush($list, $destination, -1), $r->brpop($destination, 0.1));
    var_dump($r->lmpop([$list], 'LEFT'), $r->blmpop(0.1, [$list], 'RIGHT', 2));

    $r->zadd($sorted, 1.5, 'low', 2.0, 'middle', 3.5, 'high', 5.0, 'last');
    var_dump($r->bzpopmin([$sorted], 0.1));
    var_dump($r->bzpopmax($sorted, 0.1));
    var_dump($r->zmpop([$sorted], 'MIN'), $r->bzmpop(0.1, [$sorted], 'MAX'));
    var_dump($r->blpop($list, 0.01), $r->lmpop([$list], 'LEFT'), $r->lpos($list, 'absent'));
    $r->setOption(Redis::OPT_NULL_MULTIBULK_AS_NULL, true);
    var_dump($r->blpop($list, 0.01), $r->lmpop([$list], 'LEFT'), $r->lpos($list, 'absent'));
    if ($r instanceof RedisCluster) {
        var_dump(@$r->blpop([$list, '{different}:list'], 0.1));
    }
    $r->del($list, $destination, $sorted);
}

if (($port = getenv('PHP_RS_REDIS_PORT')) !== false) {
    $r = new Redis();
    $r->connect('127.0.0.1', (int) $port);
    exercisePop($r);
}
if (($port = getenv('PHP_RS_REDIS_CLUSTER_PORT')) !== false) {
    exercisePop(new RedisCluster(null, ['127.0.0.1:' . $port]));
}
"#)
        .check(b"int(1)\narray(2) {\n  [0]=>\n  int(1)\n  [1]=>\n  int(3)\n}\nint(3)\narray(2) {\n  [0]=>\n  string(18) \"php-rs:{pops}:list\"\n  [1]=>\n  array(1) {\n    [\"binary\"]=>\n    string(3) \"a\0b\"\n  }\n}\nstring(6) \"needle\"\narray(2) {\n  [0]=>\n  string(25) \"php-rs:{pops}:destination\"\n  [1]=>\n  string(6) \"needle\"\n}\narray(2) {\n  [0]=>\n  string(18) \"php-rs:{pops}:list\"\n  [1]=>\n  array(1) {\n    [0]=>\n    string(6) \"needle\"\n  }\n}\narray(2) {\n  [0]=>\n  string(18) \"php-rs:{pops}:list\"\n  [1]=>\n  array(1) {\n    [0]=>\n    string(4) \"tail\"\n  }\n}\narray(3) {\n  [0]=>\n  string(20) \"php-rs:{pops}:sorted\"\n  [1]=>\n  string(3) \"low\"\n  [2]=>\n  string(3) \"1.5\"\n}\narray(3) {\n  [0]=>\n  string(20) \"php-rs:{pops}:sorted\"\n  [1]=>\n  string(4) \"last\"\n  [2]=>\n  string(1) \"5\"\n}\narray(2) {\n  [0]=>\n  string(20) \"php-rs:{pops}:sorted\"\n  [1]=>\n  array(1) {\n    [\"middle\"]=>\n    float(2)\n  }\n}\narray(2) {\n  [0]=>\n  string(20) \"php-rs:{pops}:sorted\"\n  [1]=>\n  array(1) {\n    [\"high\"]=>\n    float(3.5)\n  }\n}\narray(0) {\n}\nbool(false)\nbool(false)\nNULL\nNULL\nNULL\nint(1)\narray(2) {\n  [0]=>\n  int(1)\n  [1]=>\n  int(3)\n}\nint(3)\narray(2) {\n  [0]=>\n  string(18) \"php-rs:{pops}:list\"\n  [1]=>\n  array(1) {\n    [\"binary\"]=>\n    string(3) \"a\0b\"\n  }\n}\nstring(6) \"needle\"\narray(2) {\n  [0]=>\n  string(25) \"php-rs:{pops}:destination\"\n  [1]=>\n  string(6) \"needle\"\n}\narray(2) {\n  [0]=>\n  string(18) \"php-rs:{pops}:list\"\n  [1]=>\n  array(1) {\n    [0]=>\n    string(6) \"needle\"\n  }\n}\narray(2) {\n  [0]=>\n  string(18) \"php-rs:{pops}:list\"\n  [1]=>\n  array(1) {\n    [0]=>\n    string(4) \"tail\"\n  }\n}\narray(3) {\n  [0]=>\n  string(20) \"php-rs:{pops}:sorted\"\n  [1]=>\n  string(3) \"low\"\n  [2]=>\n  string(3) \"1.5\"\n}\narray(3) {\n  [0]=>\n  string(20) \"php-rs:{pops}:sorted\"\n  [1]=>\n  string(4) \"last\"\n  [2]=>\n  string(1) \"5\"\n}\narray(2) {\n  [0]=>\n  string(20) \"php-rs:{pops}:sorted\"\n  [1]=>\n  array(1) {\n    [\"middle\"]=>\n    float(2)\n  }\n}\narray(2) {\n  [0]=>\n  string(20) \"php-rs:{pops}:sorted\"\n  [1]=>\n  array(1) {\n    [\"high\"]=>\n    float(3.5)\n  }\n}\narray(0) {\n}\nbool(false)\nbool(false)\nNULL\nNULL\nNULL\nbool(false)\n", 0);
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_CLUSTER_PORT"]
#[test]
fn cluster() {
    std::env::var("PHP_RS_REDIS_CLUSTER_PORT").expect("isolated service fixture");
    super::Case::new("redis/cluster.php", r#"<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_CLUSTER_PORT');
if ($port === false) {
    exit;
}

$r = new RedisCluster(null, ['127.0.0.1:' . $port]);
$masters = $r->_masters();
var_dump(count($masters), $r->_redir());
var_dump($r->ping($masters[0]), $r->echo($masters[0], "hello\0redis"));
var_dump($r->role($masters[0])[0], $r->cluster($masters[0], 'KEYSLOT', 'php-rs:{one}'));
var_dump($r->mset(['php-rs:{one}' => 'one', 'php-rs:{two}' => "t\0wo"]));
var_dump($r->mget(['php-rs:{two}', 'php-rs:{missing}', 'php-rs:{one}']));
var_dump($r->set('php-rs:{one}', 'new'), $r->get('php-rs:{one}'));
$r->setOption(Redis::OPT_PREFIX, 'php-rs:');
$sha = $r->script('{one}', 'LOAD', 'return ARGV[1]');
var_dump($sha, $r->script('{one}', 'EXISTS', $sha), $r->evalsha($sha, ['{one}', "arg\0value"], 1));
var_dump($r->del('{one}', '{two}'), $r->close());
"#)
        .check(b"int(3)\nNULL\nbool(true)\nstring(11) \"hello\0redis\"\nstring(6) \"master\"\nint(9084)\nbool(true)\narray(3) {\n  [0]=>\n  string(4) \"t\0wo\"\n  [1]=>\n  bool(false)\n  [2]=>\n  string(3) \"one\"\n}\nbool(true)\nstring(3) \"new\"\nstring(40) \"098e0f0d1448c0a81dafe820f66d460eb09263da\"\narray(1) {\n  [0]=>\n  int(1)\n}\nstring(9) \"arg\0value\"\nint(2)\nbool(true)\n", 0);
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_CLUSTER_PORT"]
#[test]
fn cluster_collections() {
    std::env::var("PHP_RS_REDIS_CLUSTER_PORT").expect("isolated service fixture");
    super::Case::new("redis/cluster_collections.php", r#"<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_CLUSTER_PORT');
if ($port === false) {
    exit;
}

$r = new RedisCluster(null, ['127.0.0.1:' . $port]);
$r->setOption(Redis::OPT_PREFIX, 'php-rs:');
$r->setOption(Redis::OPT_SERIALIZER, Redis::SERIALIZER_PHP);
$hash = '{collections}:hash';
$list = '{collections}:list';
$set = '{collections}:set';
$dest = '{collections}:dest';
$sorted = '{collections}:sorted';
$r->del($hash, $list, $set, $dest, $sorted);

var_dump($r->hset($hash, 'a', ['bytes' => "a\0b"]));
var_dump($r->hset($hash, ['bulkA' => 'a', 'bulkB' => 'b']));
var_dump($r->hmset($hash, ['b' => 2, 'c' => null]));
var_dump($r->hsetnx($hash, 'b', 'ignored'), $r->hexists($hash, 'c'));
var_dump($r->hmget($hash, ['missing', 'b', 'a', 'c']), $r->hdel($hash, 'a', 'c'));
var_dump($r->lpush($list, 'a', ['b'], 'a'), $r->lrem($list, 'a', -1), $r->lget($list, 1));
var_dump($r->sadd($set, 'x'), $r->srandmember($set), $r->spop($set, 0));
var_dump($r->smove($set, $dest, 'x'), $r->smismember($dest, 'x', 'missing'), $r->spop($dest, 1));
var_dump($r->zadd($sorted, 1, 'x', 3, 'y'), $r->zmscore($sorted, 'y', 'missing', 'x'));
var_dump($r->zrangebyscore($sorted, '0', '4', ['withscores' => true]));
var_dump($r->zremrangebyscore($sorted, '2', '4'), $r->zrem($sorted, 'x'));
var_dump($r->touch($hash, $list), @$r->touch($hash, '{other}:list'), @$r->smove($set, '{other}:dest', 'x'));
var_dump($r->del($hash, $list, $set, $dest, $sorted));

$first = '{collections}:first';
$second = '{other}:second';
$third = '{collections}:third';
$r->del($first, $second, $third);
$r->set($first, 'existing');
var_dump($r->msetnx([$first => 1, $second => 2, $third => 3]));
var_dump($r->mget([$first, $second, $third]), @$r->exists($first, $second));
var_dump($r->multi()->msetnx([$first => 4, $third => 5])->exec());
var_dump($r->del($first, $second, $third));

var_dump($r->eval('return {KEYS[1], ARGV[1]}', [$first, "arg\0value"], 1));
var_dump($r->eval_ro('return 42'), @$r->eval('return 0', [$first, $second], 2));
var_dump($r->eval('return nil'), $r->multi()->eval('return nil')->exec());
var_dump($r->setbit($first, 3, true), $r->getbit($first, 3));
var_dump($r->setbit($first, 3, false), $r->bitcount($first));
var_dump($r->del($first));
$r->clearTransferredBytes();
$r->zadd($sorted, 1, false, 3, null);
var_dump($r->zincrby($sorted, 2, false), $r->zrem($sorted, null));
[$sent, $received] = $r->getTransferredBytes();
var_dump($sent > 0, $received > 0);
$r->clearTransferredBytes();
var_dump($r->getTransferredBytes());
$r->del($sorted);
$lex = '{collections}:lex';
$r->del($lex);
$r->zadd($lex, 1, 'a', 1, 'b');
var_dump($r->zrevrangebylex($lex, '+', '-'), $r->zrevrangebylex($lex, '+', '-', 0, 1));
$r->del($lex);

$r->zadd($first, 1, 'a', 2, 'shared');
$r->zadd($third, 3, 'shared', 4, 'b');
var_dump($r->zdiff([$first, $third]), $r->zinter([$first, $third]), $r->zunion([$first, $third]));
var_dump($r->zinterstore($sorted, [$first, $third]), $r->zpopmin($sorted));
var_dump($r->del($first, $third));
"#)
        .check(b"int(1)\nint(2)\nbool(true)\nbool(false)\nbool(true)\narray(4) {\n  [\"missing\"]=>\n  bool(false)\n  [\"b\"]=>\n  int(2)\n  [\"a\"]=>\n  array(1) {\n    [\"bytes\"]=>\n    string(3) \"a\0b\"\n  }\n  [\"c\"]=>\n  NULL\n}\nint(2)\nint(3)\nint(1)\narray(1) {\n  [0]=>\n  string(1) \"b\"\n}\nint(1)\nstring(1) \"x\"\narray(0) {\n}\nbool(true)\narray(2) {\n  [0]=>\n  int(1)\n  [1]=>\n  int(0)\n}\narray(1) {\n  [0]=>\n  string(1) \"x\"\n}\nint(2)\narray(3) {\n  [0]=>\n  float(3)\n  [1]=>\n  bool(false)\n  [2]=>\n  float(1)\n}\narray(2) {\n  [\"x\"]=>\n  float(1)\n  [\"y\"]=>\n  float(3)\n}\nint(1)\nint(1)\nint(2)\nbool(false)\nbool(false)\nint(2)\narray(3) {\n  [0]=>\n  int(0)\n  [1]=>\n  int(1)\n  [2]=>\n  int(1)\n}\narray(3) {\n  [0]=>\n  string(8) \"existing\"\n  [1]=>\n  int(2)\n  [2]=>\n  int(3)\n}\nbool(false)\narray(1) {\n  [0]=>\n  array(2) {\n    [0]=>\n    int(0)\n    [1]=>\n    int(0)\n  }\n}\nint(3)\narray(2) {\n  [0]=>\n  string(26) \"php-rs:{collections}:first\"\n  [1]=>\n  string(9) \"arg\0value\"\n}\nint(42)\nbool(false)\nNULL\narray(1) {\n  [0]=>\n  NULL\n}\nint(0)\nint(1)\nint(1)\nint(0)\nint(1)\nfloat(3)\nint(1)\nbool(true)\nbool(true)\narray(2) {\n  [0]=>\n  int(0)\n  [1]=>\n  int(0)\n}\narray(2) {\n  [0]=>\n  string(1) \"b\"\n  [1]=>\n  string(1) \"a\"\n}\narray(1) {\n  [0]=>\n  string(1) \"b\"\n}\narray(1) {\n  [0]=>\n  string(8) \"s:1:\"a\";\"\n}\narray(3) {\n  [0]=>\n  string(8) \"s:1:\"a\";\"\n  [1]=>\n  string(8) \"s:1:\"b\";\"\n  [2]=>\n  string(13) \"s:6:\"shared\";\"\n}\narray(1) {\n  [0]=>\n  string(13) \"s:6:\"shared\";\"\n}\nint(1)\narray(1) {\n  [\"shared\"]=>\n  float(5)\n}\nint(2)\n", 0);
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_CLUSTER_PORT"]
#[test]
fn cluster_config() {
    std::env::var("PHP_RS_REDIS_CLUSTER_PORT").expect("isolated service fixture");
    super::Case::new("redis/cluster_config.php", r#"<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_CLUSTER_PORT');
if ($port === false) {
    exit;
}

$seed = '127.0.0.1:' . $port;
$control = new Redis(['port' => (int) $port]);
$slotsQueries = static function () use ($control): int {
    $stats = $control->info('commandstats')['cmdstat_cluster|slots'] ?? '';
    preg_match('/^calls=(\d+)/', $stats, $match);
    return (int) ($match[1] ?? 0);
};

ini_set('redis.clusters.seeds', 'php_rs[]=' . rawurlencode($seed));
ini_set('redis.clusters.timeout', 'php_rs=1.25');
ini_set('redis.clusters.read_timeout', 'php_rs=0.75');
ini_set('redis.clusters.persistent', 'php_rs=yes');
ini_set('redis.clusters.cache_slots', '1');
$before = $slotsQueries();
$a = new RedisCluster('php_rs');
$b = new RedisCluster(null, [$seed], 1, 1);
$left = $a->_masters();
$right = $b->_masters();
sort($left);
sort($right);
var_dump($a->getOption(Redis::OPT_READ_TIMEOUT), $left === $right);
var_dump($slotsQueries() - $before, $a->ping('php-rs-cache'), $b->ping('php-rs-cache'));
try {
    new RedisCluster('php_rs_missing');
} catch (RedisClusterException $e) {
    var_dump($e->getMessage());
}
"#)
        .check(b"float(0.75)\nbool(true)\nint(1)\nbool(true)\nbool(true)\nstring(31) \"Couldn't find seeds for cluster\"\n", 0);
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_CLUSTER_PORT"]
#[test]
fn cluster_pubsub() {
    std::env::var("PHP_RS_REDIS_CLUSTER_PORT").expect("isolated service fixture");
    super::Case::new("redis/cluster_pubsub.php", r#"<?php
// requires: redis pcntl
$port = getenv('PHP_RS_REDIS_CLUSTER_PORT');
if ($port === false) {
    exit;
}
$cluster = fn() => new RedisCluster(null, ["127.0.0.1:$port"], 1, 1);
$channel = 'php-rs:cluster-subscription';
$pid = pcntl_fork();
if ($pid < 0) {
    exit(1);
}
if ($pid === 0) {
    $r = $cluster();
    for ($attempt = 0; $attempt < 200; $attempt++) {
        foreach ($r->_masters() as $node) {
            $count = $r->pubsub($node, 'NUMSUB', $channel)[1];
            if ($count === 1) {
                $r->publish($channel, "a\0b");
                exit(0);
            }
        }
        usleep(10000);
    }
    exit(1);
}
$r = $cluster();
var_dump($r->subscribe([$channel], static function (RedisCluster $r, string $channel, string $message): void {
    var_dump($channel, bin2hex($message), $r->unsubscribe([$channel]));
}));
pcntl_waitpid($pid, $status);
var_dump(pcntl_wexitstatus($status), $r->ping($channel), @$r->unsubscribe([$channel]));
"#)
        .check(r#"string(27) "php-rs:cluster-subscription"
string(6) "610062"
array(1) {
  ["php-rs:cluster-subscription"]=>
  bool(false)
}
bool(false)
int(0)
bool(true)
bool(false)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_REPLICA_CLUSTER_PORT"]
#[test]
fn cluster_replica() {
    std::env::var("PHP_RS_REDIS_REPLICA_CLUSTER_PORT").expect("isolated service fixture");
    super::Case::new("redis/cluster_replica.php", r#"<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_REPLICA_CLUSTER_PORT');
if ($port === false) {
    exit;
}

function connectNode(array $node): Redis {
    $connection = new Redis();
    $connection->connect($node[0], $node[1]);
    return $connection;
}

function getCalls(Redis $node): int {
    preg_match('/^cmdstat_get:calls=(\d+)/m', $node->rawCommand('INFO', 'commandstats'), $matches);
    return (int) ($matches[1] ?? 0);
}

$host = '127.0.0.1';
$seed = connectNode([$host, (int) $port]);
$key = 'php-rs:{replica}:key';
$slot = $seed->rawCommand('CLUSTER', 'KEYSLOT', $key);
foreach ($seed->rawCommand('CLUSTER', 'SLOTS') as $range) {
    if ($range[0] <= $slot && $slot <= $range[1] && isset($range[3])) {
        $primary = connectNode($range[2]);
        $replica = connectNode($range[3]);
        break;
    }
}
if (!isset($replica)) {
    throw new RuntimeException('Test slot requires a replica');
}

$primary->set($key, "binary\0value");
if ($primary->rawCommand('WAIT', 1, 2000) < 1) {
    throw new RuntimeException('Replica did not acknowledge the test write');
}
$cluster = new RedisCluster(null, ["$host:$port"], 1.0, 2.5);
var_dump($cluster->getOption(Redis::OPT_READ_TIMEOUT));
var_dump($cluster->setOption(Redis::OPT_READ_TIMEOUT, 1.5), $cluster->getOption(Redis::OPT_READ_TIMEOUT));
$option = RedisCluster::OPT_SLAVE_FAILOVER;
var_dump($cluster->getOption($option), $cluster->setOption($option, 4), $cluster->getOption($option));
foreach ([RedisCluster::FAILOVER_NONE, RedisCluster::FAILOVER_ERROR, RedisCluster::FAILOVER_DISTRIBUTE_SLAVES] as $mode) {
    var_dump($cluster->setOption($option, $mode), $cluster->getOption($option));
    $primaryBefore = getCalls($primary);
    $replicaBefore = getCalls($replica);
    var_dump($cluster->get($key) === "binary\0value");
    var_dump(getCalls($primary) - $primaryBefore, getCalls($replica) - $replicaBefore);
}

$primaryBefore = getCalls($primary);
$replicaBefore = getCalls($replica);
$cluster->multi()->get($key);
var_dump($cluster->getMode(), $cluster->exec(), $cluster->getMode());
var_dump(getCalls($primary) - $primaryBefore, getCalls($replica) - $replicaBefore);

var_dump($cluster->setOption($option, RedisCluster::FAILOVER_DISTRIBUTE));
for ($i = 0; $i < 16; $i++) {
    if ($cluster->get($key) !== "binary\0value") {
        throw new RuntimeException('Distributed read lost the test value');
    }
}
var_dump($cluster->del($key));
"#)
        .check(b"float(2.5)\nbool(true)\nfloat(1.5)\nint(0)\nbool(false)\nint(0)\nbool(true)\nint(0)\nbool(true)\nint(1)\nint(0)\nbool(true)\nint(1)\nbool(true)\nint(1)\nint(0)\nbool(true)\nint(3)\nbool(true)\nint(0)\nint(1)\nint(1)\narray(1) {\n  [0]=>\n  string(12) \"binary\0value\"\n}\nint(0)\nint(1)\nint(0)\nbool(true)\nint(1)\n", 0);
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_CLUSTER_PORT"]
#[test]
fn cluster_scan() {
    std::env::var("PHP_RS_REDIS_CLUSTER_PORT").expect("isolated service fixture");
    super::Case::new("redis/cluster_scan.php", r#"<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_CLUSTER_PORT');
if ($port === false) {
    exit;
}

$r = new RedisCluster(null, ['127.0.0.1:' . $port]);
$r->setOption(Redis::OPT_PREFIX, 'php-rs:');
$r->setOption(Redis::OPT_SCAN, Redis::SCAN_RETRY);
$r->setOption(Redis::OPT_SCAN, Redis::SCAN_PREFIX);
$hash = '{cluster-scan}:hash';
$set = '{cluster-scan}:set';
$sorted = '{cluster-scan}:sorted';
$r->del($hash, $set, $sorted);
$r->hset($hash, 'field', "a\0b");
$r->sadd($set, 'member');
$r->zadd($sorted, 1.5, 'score');

$cursor = null;
$found = [];
do {
    $found = array_merge($found, $r->scan($cursor, $hash, '{cluster-scan}:*', 1));
} while ($cursor !== 0);
sort($found);
var_dump($found, $r->scan($cursor, $hash, '{cluster-scan}:*'));

$r->setOption(Redis::OPT_SCAN, Redis::SCAN_NOPREFIX);
foreach (['hscan' => $hash, 'sscan' => $set, 'zscan' => $sorted] as $method => $key) {
    $cursor = null;
    var_dump($r->$method($key, $cursor), $cursor, $r->$method($key, $cursor));
}
$cursor = null;
var_dump($r->hscan('{cluster-scan}:missing', $cursor), $cursor);
try {
    $cursor = null;
    $r->hscan($set, $cursor);
} catch (RedisClusterException $e) {
    echo $e->getMessage(), "\n";
}
$r->multi();
try {
    $r->scan($cursor, $hash);
} catch (RedisClusterException $e) {
    echo $e->getMessage(), "\n";
}
var_dump($r->discard(), $r->del($hash, $set, $sorted));
"#)
        .check(b"array(3) {\n  [0]=>\n  string(26) \"php-rs:{cluster-scan}:hash\"\n  [1]=>\n  string(25) \"php-rs:{cluster-scan}:set\"\n  [2]=>\n  string(28) \"php-rs:{cluster-scan}:sorted\"\n}\nbool(false)\narray(1) {\n  [\"field\"]=>\n  string(3) \"a\0b\"\n}\nint(0)\nbool(false)\narray(1) {\n  [0]=>\n  string(6) \"member\"\n}\nint(0)\nbool(false)\narray(1) {\n  [\"score\"]=>\n  float(1.5)\n}\nint(0)\nbool(false)\narray(0) {\n}\nint(0)\nCouldn't read SCAN response\nSCAN type commands can't be called in MULTI mode\nbool(true)\nint(3)\n", 0);
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_CLUSTER_PORT"]
#[test]
fn cluster_session() {
    std::env::var("PHP_RS_REDIS_CLUSTER_PORT").expect("isolated service fixture");
    super::Case::new(
        "redis/cluster_session.php",
        r#"<?php
// requires: redis session
$port = getenv('PHP_RS_REDIS_CLUSTER_PORT');
if ($port === false) {
    exit;
}

ini_set('session.save_handler', 'rediscluster');
ini_set('session.save_path', 'seed[]=127.0.0.1:' . $port . '&prefix=php-rs-cluster-session%3A');
ini_set('session.use_cookies', '0');
ini_set('session.cache_limiter', '');
ini_set('session.gc_maxlifetime', '60');

session_id('php-rs-redis-cluster-test');
$started = session_start();
$_SESSION['value'] = [1, 2, 3];
$closed = session_write_close();
$opened = session_start();
$value = $_SESSION['value'];
$destroyed = session_destroy();

var_dump($started, $closed, $opened, $value, $destroyed);
"#,
    )
    .check(
        r#"bool(true)
bool(true)
bool(true)
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  int(3)
}
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_CLUSTER_PORT"]
#[test]
fn cluster_transaction() {
    std::env::var("PHP_RS_REDIS_CLUSTER_PORT").expect("isolated service fixture");
    super::Case::new(
        "redis/cluster_transaction.php",
        r#"<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_CLUSTER_PORT');
if ($port === false) {
    exit;
}

$seeds = ['127.0.0.1:' . $port];
$r = new RedisCluster(null, $seeds, 1, 1);
$other = new RedisCluster(null, $seeds, 1, 1);
$a = 'php-rs:{one}:tx';
$b = 'php-rs:{two}:tx';
$c = 'php-rs:{three}:tx';
$missing = 'php-rs:{one}:missing';
$r->del($a, $b, $c, $missing);

var_dump($r->multi() === $r);
var_dump($r->set($a, 'one') === $r, $r->set($b, 'two') === $r, $r->set($c, 'three') === $r);
var_dump($r->get($a)->mget([$b, $a, $c, $missing, $b])->ping($a)->get($b)->exec());

var_dump($r->watch($a));
$other->set($a, 'changed');
var_dump($r->multi()->get($a)->get($b)->get($c)->exec());
var_dump($r->watch($b), $r->unwatch());
$other->set($b, 'not watched');
var_dump($r->multi()->get($b)->exec());

var_dump($r->multi()->set($a, 'discarded')->discard(), $r->get($a));
var_dump($r->multi()->exec());

var_dump($r->multi()->rPush($a, 'wrong type')->get($a)->get($c)->exec());
$samePrimary = 'php-rs:{four}:tx';
$r->del($samePrimary);
try {
    $r->multi()->set($a, 'also discarded')->set($samePrimary, 'cross-slot')->exec();
} catch (RedisClusterException $error) {
    var_dump($error->getMessage());
}
var_dump($other->get($a), $other->get($samePrimary));
$other->del($a, $b, $c, $samePrimary);
"#,
    )
    .check(
        r#"bool(true)
bool(true)
bool(true)
bool(true)
array(7) {
  [0]=>
  bool(true)
  [1]=>
  bool(true)
  [2]=>
  bool(true)
  [3]=>
  string(3) "one"
  [4]=>
  array(5) {
    [0]=>
    string(3) "two"
    [1]=>
    string(3) "one"
    [2]=>
    string(5) "three"
    [3]=>
    bool(false)
    [4]=>
    string(3) "two"
  }
  [5]=>
  bool(true)
  [6]=>
  string(3) "two"
}
bool(true)
array(3) {
  [0]=>
  bool(false)
  [1]=>
  string(3) "two"
  [2]=>
  string(5) "three"
}
bool(true)
bool(true)
array(1) {
  [0]=>
  string(11) "not watched"
}
bool(true)
string(7) "changed"
array(0) {
}
array(3) {
  [0]=>
  bool(false)
  [1]=>
  string(7) "changed"
  [2]=>
  string(5) "three"
}
string(40) "Error processing EXEC across the cluster"
string(7) "changed"
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_PORT"]
#[test]
fn commands() {
    std::env::var("PHP_RS_REDIS_PORT").expect("isolated service fixture");
    super::Case::new("redis/commands.php", r#"<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_PORT');
if ($port === false) {
    exit;
}

$r = new Redis(['port' => (int) $port]);
$r->setOption(Redis::OPT_PREFIX, 'php-rs-commands:');
$r->del('hash', 'string', 'set', 'list', 'zset', 'zother', 'zunion');
var_dump(is_string($r->info('server')['redis_version']));
var_dump($r->command('info', 'get')[0][0]);
var_dump(array_keys($r->config('GET', 'maxmemory')));

$r->hSet('hash', 'one', "a\0b");
var_dump($r->hMget('hash', ['one', 'missing']));
var_dump($r->pipeline()->hMget('hash', ['one'])->hMget('hash', ['missing'])->exec());
$r->hMset('hash', ['array' => [], 'object' => new stdClass()]);
var_dump($r->hMget('hash', ['array', 'object']));
$r->clearLastError();
var_dump(@$r->expire('hash', 10, 'invalid'), $r->getLastError());
var_dump($r->set('string', 'temporary', [null, new stdClass(), 'EX' => 20]));
$r->set('string', 'hello');
var_dump($r->getEx('string', ['EX' => 20]), $r->ttl('string') > 0);
var_dump($r->bitcount('string', 0, 7, true));

var_dump($r->sAddArray('set', ['one', 'two']), $r->sMisMember('set', 'two', 'missing'));
$r->rPush('list', 'one', 'two', 'one');
var_dump($r->lRem('list', 'one'), $r->lRange('list', 0, -1));
$r->zAdd('zset', 1.5, 'one', 2.5, 'two');
var_dump($r->zRangeByScore('zset', '1', '3', ['withscores' => true, 'limit' => [1, 1]]));
$r->zAdd('zother', 1, 'one', 5, 'other');
var_dump($r->zUnionStore('zunion', ['zset', 'zother'], [2, 1], 'MAX'));
var_dump($r->zRange('zunion', 0, -1, true), $r->zPopMin('zset'), $r->zPopMax('zset'));
foreach ([false, true] as $nullMultibulk) {
    $r->setOption(Redis::OPT_NULL_MULTIBULK_AS_NULL, $nullMultibulk);
    var_dump($r->rawCommand('GET', 'php-rs-commands:missing'));
    var_dump($r->rawCommand('BLPOP', 'php-rs-commands:missing', 0.01));
}
$r->del('hash', 'string', 'set', 'list', 'zset', 'zother', 'zunion');
"#)
        .check(b"bool(true)\nstring(3) \"get\"\narray(1) {\n  [0]=>\n  string(9) \"maxmemory\"\n}\narray(2) {\n  [\"one\"]=>\n  string(3) \"a\0b\"\n  [\"missing\"]=>\n  bool(false)\n}\narray(2) {\n  [0]=>\n  array(1) {\n    [\"one\"]=>\n    string(3) \"a\0b\"\n  }\n  [1]=>\n  array(1) {\n    [\"missing\"]=>\n    bool(false)\n  }\n}\narray(2) {\n  [\"array\"]=>\n  string(5) \"Array\"\n  [\"object\"]=>\n  string(6) \"Object\"\n}\nbool(false)\nNULL\nbool(true)\nstring(5) \"hello\"\nbool(true)\nint(3)\nint(2)\narray(2) {\n  [0]=>\n  int(1)\n  [1]=>\n  int(0)\n}\nint(2)\narray(1) {\n  [0]=>\n  string(3) \"two\"\n}\narray(1) {\n  [\"two\"]=>\n  float(2.5)\n}\nint(3)\narray(3) {\n  [\"one\"]=>\n  float(3)\n  [\"other\"]=>\n  float(5)\n  [\"two\"]=>\n  float(5)\n}\narray(1) {\n  [\"one\"]=>\n  float(1.5)\n}\narray(1) {\n  [\"two\"]=>\n  float(2.5)\n}\nbool(false)\narray(0) {\n}\nbool(false)\nNULL\n", 0);
}

#[cfg(all(
    feature = "ext-redis-lzf",
    feature = "ext-redis-zstd",
    feature = "ext-redis-lz4"
))]
#[ignore = "requires isolated PHP_RS_REDIS_PORT"]
#[test]
fn compression() {
    std::env::var("PHP_RS_REDIS_PORT").expect("isolated service fixture");
    super::Case::new(
        "redis/compression.php",
        r#"<?php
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
"#,
    )
    .env("PHP_RS_REDIS_CODEC_MODE", "roundtrip")
    .check(
        r#"COMPRESSION_LZF
bool(true)
bool(true)
bool(true)
COMPRESSION_LZ4
bool(true)
bool(true)
bool(true)
COMPRESSION_ZSTD
bool(true)
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_CLUSTER_PORT, PHP_RS_REDIS_PORT"]
#[test]
fn geo() {
    std::env::var("PHP_RS_REDIS_CLUSTER_PORT").expect("isolated service fixture");
    std::env::var("PHP_RS_REDIS_PORT").expect("isolated service fixture");
    super::Case::new(
        "redis/geo.php",
        r#"<?php
// requires: redis
function exerciseGeo(Redis|RedisCluster $r): void {
    $r->setOption(Redis::OPT_PREFIX, 'php-rs:');
    $key = '{geo-fixture}:places';
    $destination = '{geo-fixture}:destination';
    $r->del($key, $destination);
    var_dump($r->geoadd($key, 0, 0, 'zero', 1, 1, 'one', ['NX']));
    var_dump($r->geoadd($key, 1, 1, 'zero', ['NX']));
    var_dump($r->geodist($key, 'zero', 'one', 'km'));
    var_dump($r->geohash($key, 'zero', 'one'));
    var_dump($r->geopos($key, 'one', 'missing'));
    var_dump($r->georadius_ro($key, 0, 0, 300, 'km', ['ASC', 'WITHDIST', 'COUNT' => 1]));
    var_dump($r->georadiusbymember_ro($key, 'zero', 50, 'km'));
    var_dump($r->geosearch($key, [0, 0], 300, 'km', ['ASC', 'WITHDIST', 'WITHHASH', 'WITHCOORD']));
    var_dump($r->geosearchstore($destination, $key, 'zero', [100, 100], 'km', ['STOREDIST']));
    var_dump($r->zrange($destination, 0, -1));
    var_dump(@$r->georadius($key, 0, 0, 300, 'km', ['COUNT' => 0]));
    var_dump(@$r->geosearch($key, 'zero', [1, 2, 3], 'km'));
    if ($r instanceof RedisCluster) {
        var_dump(@$r->geosearchstore('{unrelated}:destination', $key, 'zero', 100, 'km'));
    }
    var_dump($r->del($key, $destination));
    var_dump($r->geohash($key, 'missing'));
}

if (($port = getenv('PHP_RS_REDIS_PORT')) !== false) {
    $redis = new Redis();
    $redis->connect('127.0.0.1', (int) $port);
    exerciseGeo($redis);
}
if (($port = getenv('PHP_RS_REDIS_CLUSTER_PORT')) !== false) {
    exerciseGeo(new RedisCluster(null, ['127.0.0.1:' . $port]));
}
"#,
    )
    .check(
        r#"int(2)
int(0)
float(157.2934)
array(2) {
  [0]=>
  string(11) "s0000000000"
  [1]=>
  string(11) "s00twy01mt0"
}
array(2) {
  [0]=>
  array(2) {
    [0]=>
    string(18) "0.9999999403953552"
    [1]=>
    string(18) "0.9999994591429827"
  }
  [1]=>
  array(0) {
  }
}
array(1) {
  [0]=>
  array(2) {
    [0]=>
    string(4) "zero"
    [1]=>
    string(6) "0.0003"
  }
}
array(1) {
  [0]=>
  string(4) "zero"
}
array(2) {
  ["zero"]=>
  array(3) {
    [0]=>
    float(0.0003)
    [1]=>
    int(3377699720527872)
    [2]=>
    array(2) {
      [0]=>
      float(2.682209014892578E-6)
      [1]=>
      float(1.2673605796694755E-6)
    }
  }
  ["one"]=>
  array(3) {
    [0]=>
    float(157.2937)
    [1]=>
    int(3377822707026402)
    [2]=>
    array(2) {
      [0]=>
      float(0.9999999403953552)
      [1]=>
      float(0.9999994591429827)
    }
  }
}
int(1)
array(1) {
  [0]=>
  string(4) "zero"
}
bool(false)
bool(false)
int(2)
array(1) {
  [0]=>
  bool(false)
}
int(2)
int(0)
float(157.2934)
array(2) {
  [0]=>
  string(11) "s0000000000"
  [1]=>
  string(11) "s00twy01mt0"
}
array(2) {
  [0]=>
  array(2) {
    [0]=>
    string(18) "0.9999999403953552"
    [1]=>
    string(18) "0.9999994591429827"
  }
  [1]=>
  array(0) {
  }
}
array(1) {
  [0]=>
  array(2) {
    [0]=>
    string(4) "zero"
    [1]=>
    string(6) "0.0003"
  }
}
array(1) {
  [0]=>
  string(4) "zero"
}
array(2) {
  ["zero"]=>
  array(3) {
    [0]=>
    float(0.0003)
    [1]=>
    int(3377699720527872)
    [2]=>
    array(2) {
      [0]=>
      float(2.682209014892578E-6)
      [1]=>
      float(1.2673605796694755E-6)
    }
  }
  ["one"]=>
  array(3) {
    [0]=>
    float(157.2937)
    [1]=>
    int(3377822707026402)
    [2]=>
    array(2) {
      [0]=>
      float(0.9999999403953552)
      [1]=>
      float(0.9999994591429827)
    }
  }
}
int(1)
array(1) {
  [0]=>
  string(4) "zero"
}
bool(false)
bool(false)
bool(false)
int(2)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_CLUSTER_PORT, PHP_RS_REDIS_PORT"]
#[test]
fn hash_fields() {
    std::env::var("PHP_RS_REDIS_CLUSTER_PORT").expect("isolated service fixture");
    std::env::var("PHP_RS_REDIS_PORT").expect("isolated service fixture");
    super::Case::new(
        "redis/hash_fields.php",
        r#"<?php
// requires: redis
function exerciseHashExpiry(Redis|RedisCluster $r): void {
    $r->setOption(Redis::OPT_PREFIX, 'php-rs:');
    $r->setOption(Redis::OPT_SERIALIZER, Redis::SERIALIZER_PHP);
    $key = '{hash-expiry}:data';
    $r->del($key);
    $deadline = time() + 3600;
    var_dump($r->hsetex($key, ['01' => "a\0b", 3 => ['list']], ['EXAT' => $deadline]));
    var_dump($r->hsetex($key, ['01' => 'ignored'], ['FNX']));
    var_dump($r->hexpiretime($key, ['01', 3, 'missing']) === [$deadline, $deadline, -2]);
    var_dump($r->hgetex($key, [3, '01', 'missing'], 'PERSIST'));
    var_dump($r->httl($key, ['01', 3, 'missing']));
    var_dump($r->hexpire($key, 3600, ['01', 'missing'], 'NX'));
    var_dump($r->hpexpireat($key, $deadline * 1000, [3]));
    var_dump($r->hpexpiretime($key, [3]) === [$deadline * 1000]);
    var_dump($r->hpersist($key, ['01', 3, 'missing']));
    var_dump($r->hgetdel($key, ['01', 'missing', 3]), @$r->httl($key, []));
    $r->del($key);
}

if (($port = getenv('PHP_RS_REDIS_PORT')) !== false) {
    $redis = new Redis();
    $redis->connect('127.0.0.1', (int) $port);
    exerciseHashExpiry($redis);
}
if (($port = getenv('PHP_RS_REDIS_CLUSTER_PORT')) !== false) {
    exerciseHashExpiry(new RedisCluster(null, ['127.0.0.1:' . $port]));
}
"#,
    )
    .check(
        r#"int(1)
int(0)
bool(true)
array(3) {
  [3]=>
  array(1) {
    [0]=>
    string(4) "list"
  }
  [1]=>
  bool(false)
  ["missing"]=>
  bool(false)
}
array(3) {
  [0]=>
  int(3600)
  [1]=>
  int(-1)
  [2]=>
  int(-2)
}
array(2) {
  [0]=>
  int(0)
  [1]=>
  int(-2)
}
array(1) {
  [0]=>
  int(1)
}
bool(true)
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(1)
  [2]=>
  int(-2)
}
array(3) {
  [1]=>
  bool(false)
  ["missing"]=>
  bool(false)
  [3]=>
  array(1) {
    [0]=>
    string(4) "list"
  }
}
bool(false)
int(1)
int(0)
bool(true)
array(3) {
  [3]=>
  array(1) {
    [0]=>
    string(4) "list"
  }
  [1]=>
  bool(false)
  ["missing"]=>
  bool(false)
}
array(3) {
  [0]=>
  int(3600)
  [1]=>
  int(-1)
  [2]=>
  int(-2)
}
array(2) {
  [0]=>
  int(0)
  [1]=>
  int(-2)
}
array(1) {
  [0]=>
  int(1)
}
bool(true)
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(1)
  [2]=>
  int(-2)
}
array(3) {
  [1]=>
  bool(false)
  ["missing"]=>
  bool(false)
  [3]=>
  array(1) {
    [0]=>
    string(4) "list"
  }
}
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_CLUSTER_PORT, PHP_RS_REDIS_PORT"]
#[test]
fn key_ops() {
    std::env::var("PHP_RS_REDIS_CLUSTER_PORT").expect("isolated service fixture");
    std::env::var("PHP_RS_REDIS_PORT").expect("isolated service fixture");
    super::Case::new("redis/key_ops.php", r#"<?php
// requires: redis
function exerciseKeyOps(Redis|RedisCluster $r): void {
    $r->setOption(Redis::OPT_PREFIX, 'php-rs:');
    $first = '{keyops}:first';
    $second = '{keyops}:second';
    $destination = '{keyops}:destination';
    $r->del($first, $second, $destination);
    $r->set($first, 'narrow');
    $r->set($second, 'widearrow');
    var_dump($r->lcs($first, $second), $r->lcs($first, $second, ['LEN']));
    var_dump($r->lcs($first, $second, ['IDX', 'WITHMATCHLEN', 'MINMATCHLEN' => 2]));
    var_dump($r->copy($first, $second), $r->copy($first, $second, ['REPLACE' => true]), $r->get($second));
    $dump = $r->dump($first);
    var_dump($r->restore($destination, 0, $dump), $r->get($destination), $r->object('ENCODING', $first));
    var_dump($r->restore($destination, 0, $dump, ['REPLACE']));
    $r->set($first, "\xa0\x01");
    $r->set($second, "\x80\x01");
    var_dump($r->bitop('AND', $destination, $first, $second), bin2hex($r->get($destination)));
    var_dump($r->bitpos($first, true), $r->bitpos($first, true, 3, -1, true));
    if ($r instanceof RedisCluster) {
        var_dump(@$r->copy($first, $second, ['DB' => 1]), @$r->lcs($first, '{other}:key'));
    }
    $r->del($first, $second, $destination);
    $r->sadd($first, 'one', 'two');
    $r->sadd($second, 'one', 'two', 'three');
    var_dump($r->sintercard([$first, $second]), $r->sintercard([$first, $second], 1));
    var_dump($r->sinterstore([$destination, $first, $second]), $r->scard($destination));
    $r->del($first, $second, $destination);
    $r->zadd($first, 1, 'shared');
    $r->zadd($second, 5, 'shared', 3, 'separate');
    var_dump($r->zintercard([$first, $second]), $r->del($first, $second));
}

if (($port = getenv('PHP_RS_REDIS_PORT')) !== false) {
    $r = new Redis();
    $r->connect('127.0.0.1', (int) $port);
    exerciseKeyOps($r);
}
if (($port = getenv('PHP_RS_REDIS_CLUSTER_PORT')) !== false) {
    exerciseKeyOps(new RedisCluster(null, ['127.0.0.1:' . $port]));
}
"#)
        .check(r#"string(5) "arrow"
int(5)
array(4) {
  [0]=>
  string(7) "matches"
  [1]=>
  array(1) {
    [0]=>
    array(3) {
      [0]=>
      array(2) {
        [0]=>
        int(1)
        [1]=>
        int(5)
      }
      [1]=>
      array(2) {
        [0]=>
        int(4)
        [1]=>
        int(8)
      }
      [2]=>
      int(5)
    }
  }
  [2]=>
  string(3) "len"
  [3]=>
  int(5)
}
bool(false)
bool(true)
string(6) "narrow"
bool(true)
string(6) "narrow"
string(6) "embstr"
bool(true)
int(2)
string(4) "8001"
int(0)
int(15)
int(2)
int(1)
int(2)
int(2)
int(1)
int(2)
string(5) "arrow"
int(5)
array(4) {
  [0]=>
  string(7) "matches"
  [1]=>
  array(1) {
    [0]=>
    array(3) {
      [0]=>
      array(2) {
        [0]=>
        int(1)
        [1]=>
        int(5)
      }
      [1]=>
      array(2) {
        [0]=>
        int(4)
        [1]=>
        int(8)
      }
      [2]=>
      int(5)
    }
  }
  [2]=>
  string(3) "len"
  [3]=>
  int(5)
}
bool(false)
bool(true)
string(6) "narrow"
bool(true)
string(6) "narrow"
string(6) "embstr"
bool(true)
int(2)
string(4) "8001"
int(0)
int(15)
bool(false)
bool(false)
int(2)
int(1)
int(2)
int(2)
int(1)
int(2)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-redis")]
#[test]
fn metadata() {
    super::Case::new(
        "redis/metadata.php",
        r#"<?php
// requires: redis
$extension = new ReflectionExtension('redis');
var_dump($extension->getName(), $extension->getVersion(), $extension->getClassNames());
var_dump($extension->getDependencies());

foreach ([
    [Redis::class, 'connect'],
    [Redis::class, 'scan'],
    [RedisArray::class, '_target'],
    [RedisCluster::class, 'rawcommand'],
    [RedisSentinel::class, 'myid'],
] as [$class, $name]) {
    $method = new ReflectionMethod($class, $name);
    var_dump($method->isInternal(), $method->getExtensionName());
    foreach ($method->getParameters() as $parameter) {
        var_dump($parameter->getName(), $parameter->isPassedByReference());
    }
}
"#,
    )
    .check(
        r#"string(5) "redis"
string(5) "6.3.0"
array(6) {
  [0]=>
  string(5) "Redis"
  [1]=>
  string(10) "RedisArray"
  [2]=>
  string(12) "RedisCluster"
  [3]=>
  string(21) "RedisClusterException"
  [4]=>
  string(13) "RedisSentinel"
  [5]=>
  string(14) "RedisException"
}
array(4) {
  ["igbinary"]=>
  string(8) "Required"
  ["msgpack"]=>
  string(8) "Required"
  ["json"]=>
  string(8) "Required"
  ["session"]=>
  string(8) "Required"
}
bool(true)
string(5) "redis"
string(4) "host"
bool(false)
string(4) "port"
bool(false)
string(7) "timeout"
bool(false)
string(13) "persistent_id"
bool(false)
string(14) "retry_interval"
bool(false)
string(12) "read_timeout"
bool(false)
string(7) "context"
bool(false)
bool(true)
string(5) "redis"
string(8) "iterator"
bool(true)
string(7) "pattern"
bool(false)
string(5) "count"
bool(false)
string(4) "type"
bool(false)
bool(true)
string(5) "redis"
string(3) "key"
bool(false)
bool(true)
string(5) "redis"
string(14) "key_or_address"
bool(false)
string(7) "command"
bool(false)
string(4) "args"
bool(false)
bool(true)
string(5) "redis"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_PORT"]
#[test]
fn persistent() {
    std::env::var("PHP_RS_REDIS_PORT").expect("isolated service fixture");
    super::Case::new("redis/persistent.php", r#"<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_PORT');
if ($port === false) {
    exit;
}

ini_set('redis.pconnect.pool_pattern', 'i');
ini_set('redis.pconnect.connection_limit', '1');
ini_set('redis.pconnect.pool_detect_dirty', '1');
ini_set('redis.pconnect.pool_poll_timeout', '1');

$open = static function (string $id) use ($port): Redis {
    $r = new Redis();
    $r->pconnect('127.0.0.1', (int) $port, 1, $id);
    return $r;
};

$r = $open('php-rs-pool-one');
$id = $r->client('ID');
try {
    $open('php-rs-pool-one');
} catch (RedisException $e) {
    var_dump($e->getMessage());
}
$other = $open('php-rs-pool-two');
var_dump($other->client('ID') !== $id);
unset($r);
$r = $open('php-rs-pool-one');
var_dump($r->client('ID') === $id, $r->close());
$r = $open('php-rs-pool-one');
var_dump($r->client('ID') !== $id);
"#)
        .check(b"string(24) \"Connection limit reached\"\nbool(true)\nbool(true)\nbool(true)\nbool(true)\n", 0);
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_PORT"]
#[test]
fn pipeline() {
    std::env::var("PHP_RS_REDIS_PORT").expect("isolated service fixture");
    super::Case::new(
        "redis/pipeline.php",
        r#"<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_PORT');
if ($port === false) {
    exit;
}

$r = new Redis(['port' => (int) $port]);
$key = 'php-rs:transaction';
$r->del($key);
var_dump($r->pipeline()->ping()->multi()->set($key, 'v')->get($key)->exec()->ping()->exec());
var_dump($r->pipeline()->lPush($key, 'wrong type')->get($key)->exec());
var_dump($r->getLastError(), $r->clearLastError(), $r->getLastError());
$r->watch($key);
$other = new Redis(['port' => (int) $port]);
$other->set($key, 'changed');
var_dump($r->multi()->get($key)->exec(), $r->getMode());
$r->del($key);
"#,
    )
    .check(
        r#"array(3) {
  [0]=>
  bool(true)
  [1]=>
  array(2) {
    [0]=>
    bool(true)
    [1]=>
    string(1) "v"
  }
  [2]=>
  bool(true)
}
array(2) {
  [0]=>
  bool(false)
  [1]=>
  string(1) "v"
}
string(65) "WRONGTYPE Operation against a key holding the wrong kind of value"
bool(true)
NULL
bool(false)
int(0)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_PORT"]
#[test]
fn pubsub() {
    std::env::var("PHP_RS_REDIS_PORT").expect("isolated service fixture");
    super::Case::new("redis/pubsub.php", r#"<?php
// requires: redis pcntl
$port = getenv('PHP_RS_REDIS_PORT');
if ($port === false) {
    exit;
}

$channel = 'php-rs:subscription';
$pid = pcntl_fork();
if ($pid < 0) {
    exit(1);
}
if ($pid === 0) {
    $r = new Redis(['port' => (int) $port]);
    for ($attempt = 0; $attempt < 200; $attempt++) {
        $count = $r->rawCommand('PUBSUB', 'NUMSUB', $channel)[1];
        if ($count === 1) {
            exit($r->publish($channel, "a\0b") === 1 ? 0 : 1);
        }
        usleep(10000);
    }
    exit(1);
}

$r = new Redis(['port' => (int) $port, 'readTimeout' => 3]);
var_dump($r->subscribe([$channel], static function (Redis $r, string $channel, string $message): void {
    var_dump($channel, bin2hex($message), $r->unsubscribe([$channel]));
}));
pcntl_waitpid($pid, $status);
var_dump(pcntl_wexitstatus($status), $r->ping());
"#)
        .check(r#"string(19) "php-rs:subscription"
string(6) "610062"
array(1) {
  ["php-rs:subscription"]=>
  bool(true)
}
bool(true)
int(0)
bool(true)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_PORT"]
#[test]
fn reconnect() {
    std::env::var("PHP_RS_REDIS_PORT").expect("isolated service fixture");
    super::Case::new("redis/reconnect.php", r#"<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_PORT');
if ($port === false) {
    exit;
}

$host = '127.0.0.1';
$port = (int) $port;
$admin = new Redis(['host' => $host, 'port' => $port]);
$user = 'php-rs-reconnect';
$admin->acl('SETUSER', $user, 'reset', 'on', '>reconnect-pass', '~*', '+@all');
$read = new Redis([
    'host' => $host, 'port' => $port, 'auth' => [$user, 'reconnect-pass'], 'database' => 3,
    'maxRetries' => 1, 'backoff' => ['algorithm' => Redis::BACKOFF_ALGORITHM_CONSTANT, 'base' => 1, 'cap' => 1],
]);
$key = 'php-rs:reconnect';
var_dump($read->getOption(Redis::OPT_BACKOFF_BASE), $read->getOption(Redis::OPT_BACKOFF_CAP));
$read->set($key, 'database three');
$admin->rawCommand('CLIENT', 'KILL', 'ID', $read->client('ID'));
usleep(30000);
var_dump($read->get($key), $read->getDBNum(), $read->acl('WHOAMI'));
$read->del($key);
var_dump($read->reset(), $read->getDBNum(), $read->acl('WHOAMI'));

$read->setOption(Redis::OPT_MAX_RETRIES, 0);
$admin->rawCommand('CLIENT', 'KILL', 'ID', $read->client('ID'));
usleep(30000);
try {
    $read->ping();
} catch (RedisException $e) {
    echo $e->getMessage(), "\n";
}

$read = new Redis();
$read->connect($host, $port, 0, null, 3);
var_dump($read->getOption(Redis::OPT_BACKOFF_BASE), $read->getOption(Redis::OPT_BACKOFF_CAP));
$id = $read->client('ID');
$read->watch($key);
$admin->rawCommand('CLIENT', 'KILL', 'ID', $id);
usleep(30000);
try {
    $read->get($key);
} catch (RedisException $e) {
    echo $e->getMessage(), "\n";
}
$admin->acl('DELUSER', $user);
"#)
        .check(r#"int(1)
int(1)
string(14) "database three"
int(3)
string(16) "php-rs-reconnect"
bool(true)
int(0)
string(16) "php-rs-reconnect"
Connection lost
int(3)
int(3)
Connection lost and socket is in MULTI/watching mode
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_SENTINEL_PORT"]
#[test]
fn sentinel() {
    std::env::var("PHP_RS_REDIS_SENTINEL_PORT").expect("isolated service fixture");
    super::Case::new("redis/sentinel.php", r#"<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_SENTINEL_PORT');
if ($port === false) {
    exit;
}

$s = new RedisSentinel(['host' => '127.0.0.1', 'port' => (int) $port]);
$name = 'php-rs-redis';
var_dump($s->ping());
var_dump($s->getMasterAddrByName($name));
var_dump($s->master($name)['name']);
var_dump($s->masters()[0]['name']);
var_dump($s->sentinels($name), $s->slaves($name));
var_dump($s->ckquorum($name), strlen($s->myid()));
var_dump($s->getMasterAddrByName('missing'));

$observer = new Redis(['port' => (int) $port]);
$clientId = static function () use ($observer) {
    $clients = array_filter($observer->client('LIST'), static fn($client) => $client['cmd'] === 'ping');
    return array_column($clients, 'id')[0];
};
$open = static fn() => new RedisSentinel(['port' => (int) $port, 'persistent' => 'php-rs-sentinel']);
$persistent = $open();
var_dump($persistent->ping());
$id = $clientId();
unset($persistent);
$persistent = $open();
var_dump($persistent->ping(), $id === $clientId());
"#)
        .check(r#"bool(true)
array(2) {
  [0]=>
  string(9) "127.0.0.1"
  [1]=>
  string(4) "6379"
}
string(12) "php-rs-redis"
string(12) "php-rs-redis"
array(0) {
}
array(0) {
}
bool(true)
int(40)
array(0) {
}
bool(true)
bool(true)
bool(true)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_PORT"]
#[test]
fn session() {
    std::env::var("PHP_RS_REDIS_PORT").expect("isolated service fixture");
    super::Case::new("redis/session.php", r#"<?php
// requires: redis session
$port = getenv('PHP_RS_REDIS_PORT');
if ($port === false) {
    exit;
}

ini_set('session.save_handler', 'redis');
ini_set('session.save_path', 'tcp://127.0.0.1:' . $port . '?prefix=php-rs-session%3A&database=2');
ini_set('session.use_cookies', '0');
ini_set('session.cache_limiter', '');
ini_set('redis.session.locking_enabled', '1');
ini_set('redis.session.lock_expire', '15');
ini_set('session.gc_maxlifetime', '300');

$r = new Redis(['port' => (int) $port, 'database' => 2]);
$id = 'php-rs-redis-test';
$key = 'php-rs-session:' . $id;
$r->del($key, $key . '_LOCK');

session_id($id);
$started = session_start();
$locked = $r->exists($key . '_LOCK');
$_SESSION['value'] = "a\0b";
$wrote = session_write_close();
$raw = $r->get($key);
$unlocked = !$r->exists($key . '_LOCK');
$ttl = $r->ttl($key);
$reopened = session_start();
$value = $_SESSION['value'];
$destroyed = session_destroy();

var_dump($started, $locked, $wrote, $raw, $unlocked, $ttl > 0 && $ttl <= 300);
var_dump($reopened, $value, $destroyed, $r->exists($key), $r->exists($key . '_LOCK'));
"#)
        .check(b"bool(true)\nint(1)\nbool(true)\nstring(16) \"value|s:3:\"a\0b\";\"\nbool(true)\nbool(true)\nbool(true)\nstring(3) \"a\0b\"\nbool(true)\nint(0)\nint(0)\n", 0);
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_CLUSTER_PORT, PHP_RS_REDIS_PORT"]
#[test]
fn sort_and_meta() {
    std::env::var("PHP_RS_REDIS_CLUSTER_PORT").expect("isolated service fixture");
    std::env::var("PHP_RS_REDIS_PORT").expect("isolated service fixture");
    super::Case::new("redis/sort_and_meta.php", r#"<?php
// requires: redis
function exerciseSortAndMetadata(Redis|RedisCluster $r): void {
    if ($r instanceof Redis) { $r->setOption(Redis::OPT_PREFIX, 'php-rs:'); }
    $list = '{sort-meta}:list';
    $hash = '{sort-meta}:hash';
    $source = '{sort-meta}:sorted';
    $destination = '{sort-meta}:destination';
    $r->del($list, $hash, $source, $destination);
    $r->rpush($list, '20', '1', '10', '3');
    var_dump($r->sort($list, ['sort' => 'DESC', 'limit' => [1, 2]]));
    var_dump($r->sort_ro($list, ['ALPHA' => true]));
    if ($r instanceof Redis) {
        var_dump(@$r->sortAscAlpha($list), $r->sort($list, ['GET' => '#']));
    } else {
        var_dump(@$r->sort($list, ['BY' => '*']), @$r->sort_ro($list, ['GET' => '#']));
    }
    $r->setOption(Redis::OPT_SERIALIZER, Redis::SERIALIZER_PHP);
    $value = ["a\0b", 42];
    $r->set($destination, $value);
    var_dump($r->getWithMeta($destination), $r->getWithMeta('{sort-meta}:missing'));
    $r->hset($hash, 'field', $value);
    var_dump($r->hGetWithMeta($hash, 'field'), $r->hrandfield($hash), $r->hrandfield($hash, ['WITHVALUES']));
    $r->zadd($source, 1.5, 'member');
    var_dump($r->zrandmember($source), $r->zrandmember($source, ['COUNT' => 1, 'WITHSCORES' => true]));
    var_dump($r->zrangestore($destination, $source, 0, -1), $r->zrange($destination, 0, -1));
    $r->del($list, $hash, $source, $destination);
}

if (($port = getenv('PHP_RS_REDIS_PORT')) !== false) {
    $r = new Redis();
    $r->connect('127.0.0.1', (int) $port);
    exerciseSortAndMetadata($r);
}
if (($port = getenv('PHP_RS_REDIS_CLUSTER_PORT')) !== false) {
    exerciseSortAndMetadata(new RedisCluster(null, ['127.0.0.1:' . $port]));
}
"#)
        .check(b"array(2) {\n  [0]=>\n  string(2) \"10\"\n  [1]=>\n  string(1) \"3\"\n}\narray(4) {\n  [0]=>\n  string(1) \"1\"\n  [1]=>\n  string(2) \"10\"\n  [2]=>\n  string(2) \"20\"\n  [3]=>\n  string(1) \"3\"\n}\narray(4) {\n  [0]=>\n  string(1) \"1\"\n  [1]=>\n  string(2) \"10\"\n  [2]=>\n  string(2) \"20\"\n  [3]=>\n  string(1) \"3\"\n}\narray(4) {\n  [0]=>\n  string(1) \"1\"\n  [1]=>\n  string(1) \"3\"\n  [2]=>\n  string(2) \"10\"\n  [3]=>\n  string(2) \"20\"\n}\narray(2) {\n  [0]=>\n  array(2) {\n    [0]=>\n    string(3) \"a\0b\"\n    [1]=>\n    int(42)\n  }\n  [1]=>\n  array(1) {\n    [\"length\"]=>\n    int(29)\n  }\n}\narray(2) {\n  [0]=>\n  bool(false)\n  [1]=>\n  array(1) {\n    [\"length\"]=>\n    int(-1)\n  }\n}\narray(2) {\n  [0]=>\n  array(2) {\n    [0]=>\n    string(3) \"a\0b\"\n    [1]=>\n    int(42)\n  }\n  [1]=>\n  array(1) {\n    [\"length\"]=>\n    int(29)\n  }\n}\nstring(5) \"field\"\narray(1) {\n  [\"field\"]=>\n  string(29) \"a:2:{i:0;s:3:\"a\0b\";i:1;i:42;}\"\n}\nstring(6) \"member\"\narray(1) {\n  [\"member\"]=>\n  float(1.5)\n}\nint(1)\narray(1) {\n  [0]=>\n  string(6) \"member\"\n}\narray(2) {\n  [0]=>\n  string(2) \"10\"\n  [1]=>\n  string(1) \"3\"\n}\narray(4) {\n  [0]=>\n  string(1) \"1\"\n  [1]=>\n  string(2) \"10\"\n  [2]=>\n  string(2) \"20\"\n  [3]=>\n  string(1) \"3\"\n}\nbool(false)\nbool(false)\narray(2) {\n  [0]=>\n  array(2) {\n    [0]=>\n    string(3) \"a\0b\"\n    [1]=>\n    int(42)\n  }\n  [1]=>\n  array(1) {\n    [\"length\"]=>\n    int(29)\n  }\n}\narray(2) {\n  [0]=>\n  bool(false)\n  [1]=>\n  array(1) {\n    [\"length\"]=>\n    int(-1)\n  }\n}\narray(2) {\n  [0]=>\n  array(2) {\n    [0]=>\n    string(3) \"a\0b\"\n    [1]=>\n    int(42)\n  }\n  [1]=>\n  array(1) {\n    [\"length\"]=>\n    int(29)\n  }\n}\nstring(5) \"field\"\narray(1) {\n  [\"field\"]=>\n  float(0)\n}\nstring(6) \"member\"\narray(1) {\n  [\"member\"]=>\n  float(1.5)\n}\nint(1)\narray(1) {\n  [0]=>\n  string(6) \"member\"\n}\n", 0);
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_PORT"]
#[test]
fn standalone() {
    std::env::var("PHP_RS_REDIS_PORT").expect("isolated service fixture");
    super::Case::new("redis/standalone.php", r#"<?php
// requires: redis
// Run against an isolated Redis fixture by setting PHP_RS_REDIS_PORT.
$port = getenv('PHP_RS_REDIS_PORT');
if ($port === false) {
    exit;
}

$r = new Redis();
var_dump(phpversion('redis'), (new ReflectionClass(RedisException::class))->getParentClass()->getName());
var_dump($r->isConnected(), $r->connect('127.0.0.1', (int) $port));
$prefix = 'php-rs-redis:';
$r->setOption(Redis::OPT_PREFIX, $prefix);
$r->del('string', 'counter', 'hash', 'list', 'set', 'zset', 'missing');
var_dump($r->set('string', "a\0b\xff"), bin2hex($r->get('string')));
var_dump($r->mget(['string', 'missing']), $r->set('string', 'new', ['NX']));
var_dump($r->set('string', 'new', ['GET']), $r->get('string'));
var_dump($r->incr('counter'), $r->incr('counter', 3), $r->decr('counter'));
var_dump($r->hSet('hash', 'f', 'v'), $r->hGetAll('hash'));
var_dump($r->rPush('list', 'first', 'second'), $r->lRange('list', 0, -1), $r->lPop('list'));
var_dump($r->sAdd('set', 'member'), $r->sMembers('set'));
var_dump($r->zAdd('zset', 1.5, 'member'), $r->zRange('zset', 0, -1, true));

var_dump($r->pipeline()->set('counter', 2)->incr('counter')->get('missing')->exec());
var_dump($r->multi()->set('counter', 4)->incr('counter')->get('counter')->exec());
var_dump($r->multi()->set('counter', 99)->discard(), $r->get('counter'));

$cursor = null;
var_dump($r->hScan('hash', $cursor), $cursor, $r->hScan('hash', $cursor));
var_dump($r->getLastError(), $r->get('hash'), $r->getLastError(), $r->clearLastError());

$r->setOption(Redis::OPT_SERIALIZER, Redis::SERIALIZER_PHP);
var_dump($r->set('string', ['foo' => [1, null, false]]), $r->get('string'));
$r->setOption(Redis::OPT_SERIALIZER, Redis::SERIALIZER_JSON);
var_dump($r->set('string', [1, null, false]), $r->get('string'));
$packed = $r->_pack(['<tag>' => 1729]);
var_dump($packed, $r->_unpack($packed));
$r->del('zset');
$r->zAdd('zset', 1.5, 'member');
var_dump($r->zRange('zset', 0, -1, true));

$r->del('string', 'counter', 'hash', 'list', 'set', 'zset');
var_dump($r->close(), $r->isConnected());
"#)
        .check(b"string(5) \"6.3.0\"\nstring(16) \"RuntimeException\"\nbool(false)\nbool(true)\nbool(true)\nstring(8) \"610062ff\"\narray(2) {\n  [0]=>\n  string(4) \"a\0b\xff\"\n  [1]=>\n  bool(false)\n}\nbool(false)\nstring(4) \"a\0b\xff\"\nstring(3) \"new\"\nint(1)\nint(4)\nint(3)\nint(1)\narray(1) {\n  [\"f\"]=>\n  string(1) \"v\"\n}\nint(2)\narray(2) {\n  [0]=>\n  string(5) \"first\"\n  [1]=>\n  string(6) \"second\"\n}\nstring(5) \"first\"\nint(1)\narray(1) {\n  [0]=>\n  string(6) \"member\"\n}\nint(1)\narray(1) {\n  [\"member\"]=>\n  float(1.5)\n}\narray(3) {\n  [0]=>\n  bool(true)\n  [1]=>\n  int(3)\n  [2]=>\n  bool(false)\n}\narray(3) {\n  [0]=>\n  bool(true)\n  [1]=>\n  int(5)\n  [2]=>\n  string(1) \"5\"\n}\nbool(true)\nstring(1) \"5\"\narray(1) {\n  [\"f\"]=>\n  string(1) \"v\"\n}\nint(0)\nbool(false)\nNULL\nbool(false)\nstring(65) \"WRONGTYPE Operation against a key holding the wrong kind of value\"\nbool(true)\nbool(true)\narray(1) {\n  [\"foo\"]=>\n  array(3) {\n    [0]=>\n    int(1)\n    [1]=>\n    NULL\n    [2]=>\n    bool(false)\n  }\n}\nbool(true)\narray(3) {\n  [0]=>\n  int(1)\n  [1]=>\n  NULL\n  [2]=>\n  bool(false)\n}\nstring(24) \"{\"\\u003Ctag\\u003E\":1729}\"\narray(1) {\n  [\"<tag>\"]=>\n  int(1729)\n}\narray(1) {\n  [\"member\"]=>\n  float(1.5)\n}\nbool(true)\nbool(false)\n", 0);
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_CLUSTER_PORT, PHP_RS_REDIS_PORT"]
#[test]
fn streams() {
    std::env::var("PHP_RS_REDIS_CLUSTER_PORT").expect("isolated service fixture");
    std::env::var("PHP_RS_REDIS_PORT").expect("isolated service fixture");
    super::Case::new("redis/streams.php", r#"<?php
// requires: redis
function exerciseStreams(Redis|RedisCluster $r): void {
    $r->setOption(Redis::OPT_PREFIX, 'php-rs:');
    $r->setOption(Redis::OPT_SERIALIZER, Redis::SERIALIZER_PHP);
    $key = '{streams}:one';
    $second = '{streams}:two';
    $r->del($key, $second);
    var_dump($r->xadd($key, '1-0', ['binary' => "a\0b", 'array' => [1, 2]]));
    var_dump($r->xadd($key, '2-0', ['field' => null]), $r->xadd($second, '1-0', ['n' => 1]));
    var_dump($r->xrange($key, '-', '+'), $r->xrevrange($key, '+', '-', 1));
    var_dump($r->xread([$key => '1-0', $second => '0-0']));
    var_dump($r->xread([$key => '2-0']));
    $r->setOption(Redis::OPT_NULL_MULTIBULK_AS_NULL, true);
    var_dump($r->xread([$key => '2-0']));
    $r->setOption(Redis::OPT_NULL_MULTIBULK_AS_NULL, false);

    var_dump($r->xgroup('CREATE', $key, 'group', '0'));
    var_dump($r->xreadgroup('group', 'one', [$key => '>'], 2));
    var_dump($r->xreadgroup('group', 'one', [$key => '>'], null, null));
    var_dump($r->xpending($key, 'group')[0]);
    var_dump($r->xclaim($key, 'group', 'two', 0, ['1-0'], []));
    var_dump($r->xautoclaim($key, 'group', 'three', 0, '0-0', 10, true));
    var_dump($r->xack($key, 'group', ['1-0']), $r->xdel($key, ['2-0']));
    var_dump($r->xreadgroup('group', 'three', [$key => '0-0'], 2));
    $info = $r->xinfo('STREAM', $key);
    var_dump($info['length'], $info['last-generated-id'], $info['groups']);
    var_dump($r->xtrim($key, 0), $r->xlen($key));
    var_dump($r->xgroup('DESTROY', $key, 'group'));
    if ($r instanceof RedisCluster) {
        var_dump(@$r->xread([$key => '0-0', '{other}:two' => '0-0']));
    }
    var_dump($r->del($key, $second));
}

if (($port = getenv('PHP_RS_REDIS_PORT')) !== false) {
    $r = new Redis();
    $r->connect('127.0.0.1', (int) $port);
    exerciseStreams($r);
}
if (($port = getenv('PHP_RS_REDIS_CLUSTER_PORT')) !== false) {
    exerciseStreams(new RedisCluster(null, ['127.0.0.1:' . $port]));
}
"#)
        .check(b"string(3) \"1-0\"\nstring(3) \"2-0\"\nstring(3) \"1-0\"\narray(2) {\n  [\"1-0\"]=>\n  array(2) {\n    [\"binary\"]=>\n    string(3) \"a\0b\"\n    [\"array\"]=>\n    array(2) {\n      [0]=>\n      int(1)\n      [1]=>\n      int(2)\n    }\n  }\n  [\"2-0\"]=>\n  array(1) {\n    [\"field\"]=>\n    NULL\n  }\n}\narray(1) {\n  [\"2-0\"]=>\n  array(1) {\n    [\"field\"]=>\n    NULL\n  }\n}\narray(2) {\n  [\"php-rs:{streams}:one\"]=>\n  array(1) {\n    [\"2-0\"]=>\n    array(1) {\n      [\"field\"]=>\n      NULL\n    }\n  }\n  [\"php-rs:{streams}:two\"]=>\n  array(1) {\n    [\"1-0\"]=>\n    array(1) {\n      [\"n\"]=>\n      int(1)\n    }\n  }\n}\narray(0) {\n}\nNULL\nbool(true)\narray(1) {\n  [\"php-rs:{streams}:one\"]=>\n  array(2) {\n    [\"1-0\"]=>\n    array(2) {\n      [\"binary\"]=>\n      string(3) \"a\0b\"\n      [\"array\"]=>\n      array(2) {\n        [0]=>\n        int(1)\n        [1]=>\n        int(2)\n      }\n    }\n    [\"2-0\"]=>\n    array(1) {\n      [\"field\"]=>\n      NULL\n    }\n  }\n}\narray(0) {\n}\nint(2)\narray(1) {\n  [\"1-0\"]=>\n  array(2) {\n    [\"binary\"]=>\n    string(3) \"a\0b\"\n    [\"array\"]=>\n    array(2) {\n      [0]=>\n      int(1)\n      [1]=>\n      int(2)\n    }\n  }\n}\narray(3) {\n  [0]=>\n  string(3) \"0-0\"\n  [1]=>\n  array(2) {\n    [0]=>\n    string(3) \"1-0\"\n    [1]=>\n    string(3) \"2-0\"\n  }\n  [2]=>\n  array(0) {\n  }\n}\nint(1)\nint(1)\narray(1) {\n  [\"php-rs:{streams}:one\"]=>\n  array(1) {\n    [\"2-0\"]=>\n    NULL\n  }\n}\nint(1)\nstring(3) \"2-0\"\nint(1)\nint(1)\nint(0)\nint(1)\nint(2)\nstring(3) \"1-0\"\nstring(3) \"2-0\"\nstring(3) \"1-0\"\narray(2) {\n  [\"1-0\"]=>\n  array(2) {\n    [\"binary\"]=>\n    string(3) \"a\0b\"\n    [\"array\"]=>\n    array(2) {\n      [0]=>\n      int(1)\n      [1]=>\n      int(2)\n    }\n  }\n  [\"2-0\"]=>\n  array(1) {\n    [\"field\"]=>\n    NULL\n  }\n}\narray(1) {\n  [\"2-0\"]=>\n  array(1) {\n    [\"field\"]=>\n    NULL\n  }\n}\narray(2) {\n  [\"php-rs:{streams}:one\"]=>\n  array(1) {\n    [\"2-0\"]=>\n    array(1) {\n      [\"field\"]=>\n      NULL\n    }\n  }\n  [\"php-rs:{streams}:two\"]=>\n  array(1) {\n    [\"1-0\"]=>\n    array(1) {\n      [\"n\"]=>\n      int(1)\n    }\n  }\n}\narray(0) {\n}\nNULL\nbool(true)\narray(1) {\n  [\"php-rs:{streams}:one\"]=>\n  array(2) {\n    [\"1-0\"]=>\n    array(2) {\n      [\"binary\"]=>\n      string(3) \"a\0b\"\n      [\"array\"]=>\n      array(2) {\n        [0]=>\n        int(1)\n        [1]=>\n        int(2)\n      }\n    }\n    [\"2-0\"]=>\n    array(1) {\n      [\"field\"]=>\n      NULL\n    }\n  }\n}\narray(0) {\n}\nint(2)\narray(1) {\n  [\"1-0\"]=>\n  array(2) {\n    [\"binary\"]=>\n    string(3) \"a\0b\"\n    [\"array\"]=>\n    array(2) {\n      [0]=>\n      int(1)\n      [1]=>\n      int(2)\n    }\n  }\n}\narray(3) {\n  [0]=>\n  string(3) \"0-0\"\n  [1]=>\n  array(2) {\n    [0]=>\n    string(3) \"1-0\"\n    [1]=>\n    string(3) \"2-0\"\n  }\n  [2]=>\n  array(0) {\n  }\n}\nint(1)\nint(1)\narray(1) {\n  [\"php-rs:{streams}:one\"]=>\n  array(1) {\n    [\"2-0\"]=>\n    NULL\n  }\n}\nint(1)\nstring(3) \"2-0\"\nint(1)\nint(1)\nint(0)\nint(1)\nbool(false)\nint(2)\n", 0);
}

#[cfg(all(feature = "ext-openssl", feature = "ext-redis"))]
#[ignore = "requires isolated PHP_RS_REDIS_TLS_CA, PHP_RS_REDIS_TLS_PORT"]
#[test]
fn tls() {
    std::env::var("PHP_RS_REDIS_TLS_CA").expect("isolated service fixture");
    std::env::var("PHP_RS_REDIS_TLS_PORT").expect("isolated service fixture");
    super::Case::new(
        "redis/tls.php",
        r#"<?php
// requires: redis openssl
$port = getenv('PHP_RS_REDIS_TLS_PORT');
$ca = getenv('PHP_RS_REDIS_TLS_CA');
if ($port === false || $ca === false) {
    exit;
}

$r = new Redis();
$context = ['stream' => ['cafile' => $ca, 'verify_peer' => true, 'verify_peer_name' => true]];
var_dump($r->connect('tls://127.0.0.1', (int) $port, 1, null, 0, 1, $context));
var_dump($r->ping(), $r->set('php-rs:tls', 'secure'), $r->get('php-rs:tls'));
$r->del('php-rs:tls');
var_dump($r->close());
"#,
    )
    .check(
        b"bool(true)\nbool(true)\nbool(true)\nstring(6) \"secure\"\nbool(true)\n",
        0,
    );
}

#[cfg(feature = "ext-redis")]
#[ignore = "requires isolated PHP_RS_REDIS_VECTOR_PORT"]
#[test]
fn vector() {
    std::env::var("PHP_RS_REDIS_VECTOR_PORT").expect("isolated service fixture");
    super::Case::new("redis/vector.php", r#"<?php
// requires: redis
$port = getenv('PHP_RS_REDIS_VECTOR_PORT');
if ($port === false) {
    exit;
}

$r = new Redis();
$r->connect('127.0.0.1', (int) $port);
$r->setOption(Redis::OPT_PREFIX, 'php-rs:');
$key = '{vector}:items';
$r->del($key);
var_dump($r->vadd($key, [1, 0], 'first', ['NOQUANT', 'SETATTR' => ['category' => 'first']]));
var_dump($r->vadd($key, [0, 1], 'second', ['VALUES', 'NOQUANT']));
var_dump($r->vcard($key), $r->vdim($key), $r->vismember($key, 'first'), $r->vismember($key, 'missing'));
$info = $r->vinfo($key);
var_dump($info['quant-type'], $info['vector-dim'], $info['attributes-count']);
var_dump($r->vemb($key, 'first'), $r->vsim($key, [1, 0], ['WITHSCORES', 'COUNT' => 1]));
var_dump($r->vgetattr($key, 'first'), $r->vsetattr($key, 'second', ['category' => 'second']));
var_dump($r->vgetattr($key, 'second', true), $r->vsim($key, 'first', ['COUNT' => 1, 'ELE']));
$range = $r->rawCommand('COMMAND', 'INFO', 'VRANGE');
if (!empty($range[0])) {
    var_dump($r->vrange($key, '-', '+', 1));
}
var_dump($r->vrem($key, 'first'), $r->vrandmember($key), $r->vrandmember($key, 1));
$links = $r->vlinks($key, 'second');
var_dump(is_array($links) && $links !== [] && array_unique(array_map('count', $links)) === [0]);
var_dump($r->del($key));
"#)
        .check(r#"int(1)
int(1)
int(2)
int(2)
bool(true)
bool(false)
string(3) "f32"
int(2)
int(1)
array(2) {
  [0]=>
  string(1) "1"
  [1]=>
  string(1) "0"
}
array(1) {
  ["first"]=>
  float(1)
}
array(1) {
  ["category"]=>
  string(5) "first"
}
int(1)
string(21) "{"category":"second"}"
array(1) {
  [0]=>
  string(5) "first"
}
array(1) {
  [0]=>
  string(5) "first"
}
int(1)
string(6) "second"
array(1) {
  [0]=>
  string(6) "second"
}
bool(true)
int(1)
"#.as_bytes(), 0);
}

#[cfg(all(feature = "ext-redis-lz4", feature = "ext-redis-zstd"))]
#[test]
fn compression_levels() {
    super::Case::new(
        "redis/compression_levels.php",
        r#"<?php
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
"#,
    )
    .check(
        r#"COMPRESSION_LZ4
bool(true)
Invalid compressed data or uncompression error
Invalid compressed data or uncompression error
COMPRESSION_ZSTD
bool(true)
Invalid compressed data or uncompression error
Invalid compressed data or uncompression error
"#
        .as_bytes(),
        0,
    );
}
