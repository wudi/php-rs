# Use Redis with php-rs

The built-in Redis extension targets phpredis 6.3.0. It exposes `Redis`,
`RedisArray`, `RedisCluster`, and `RedisSentinel` and uses the Rust `redis` crate
for RESP. The extension connects to an external Redis server.

## Enable the extension

The full [native releases](releases.md) include Redis. To enable it in a source
build, install the [build dependencies](build.md) and run these commands from
the repository root.

```sh
cargo build --release --locked -p php-cli --features ext-redis
export PATH="$PWD/target/release:$PATH"
php-rs -n --ri redis
```

## Connect and run a pipeline

Use a Redis server on `127.0.0.1:6379`. If you need a local instance, run
the following in another terminal and leave it running for the examples.

```sh
docker run --rm -p 127.0.0.1:6379:6379 redis:8.4-alpine
```

Save this script as `cache.php`. It batches a write and a read into one
pipeline, then prints the replies in command order. The key expires after
60 seconds.

```php
<?php
$port = (int) (getenv('REDIS_PORT') ?: 6379);
$redis = new Redis();
$redis->connect('127.0.0.1', $port);

$key = 'php-rs:demo:' . bin2hex(random_bytes(8));
[$stored, $message] = $redis->pipeline()
    ->setex($key, 60, 'hello')
    ->get($key)
    ->exec();

var_dump($stored, $message);
```

Run `php-rs -n cache.php`. The output contains `bool(true)` followed by
`string(5) "hello"`. Set `REDIS_PORT` if you mapped Redis to a different port.
Use `multi()` and `exec()` to group commands into a Redis transaction. The
extension also supports subscriptions, Streams, vector sets on Redis 8.4 or
newer, cluster replica routing, and RedisArray key migration.

## Store PHP sessions in Redis

Configure the `redis` session handler and set `session.save_path` to the
server URI. This example uses a dedicated key prefix, session locking, and a
five-minute session lifetime. Save it as `session.php`.

```php
<?php
$port = (int) (getenv('REDIS_PORT') ?: 6379);
ini_set('session.save_handler', 'redis');
ini_set('session.save_path', 'tcp://127.0.0.1:' . $port . '?prefix=phprs-demo%3A');
ini_set('redis.session.locking_enabled', '1');
ini_set('session.gc_maxlifetime', '300');

session_id(bin2hex(random_bytes(16)));
session_start();
$_SESSION['message'] = 'stored in Redis';
session_write_close();

session_start();
$message = $_SESSION['message'];
session_destroy();
echo $message, PHP_EOL;
```

Run `php-rs -n session.php`. It prints `stored in Redis` after reading the
session back and deleting it.

## Enable optional wire formats

Use matching serializers and compression options when php-rs and phpredis
share stored data. To add these codecs to a source build, include the relevant
features in the Cargo feature list alongside `ext-redis`.

| Cargo feature | Redis option value |
| --- | --- |
| `ext-redis-igbinary` | `Redis::SERIALIZER_IGBINARY` |
| `ext-redis-msgpack` | `Redis::SERIALIZER_MSGPACK` |
| `ext-redis-lzf` | `Redis::COMPRESSION_LZF` |
| `ext-redis-lz4` | `Redis::COMPRESSION_LZ4` |
| `ext-redis-zstd` | `Redis::COMPRESSION_ZSTD` |

Set `Redis::OPT_SERIALIZER` or `Redis::OPT_COMPRESSION` with `setOption()`
before writing and reading the values. `Redis::OPT_COMPRESSION_LEVEL` selects
high-compression LZ4 at levels 1 through 12 and regular LZ4 otherwise.
Zstandard uses level 3 for nonpositive values and caps the level at 22.
Both codecs use Rust implementations and require no system codec packages.
See the
[Redis test workflow](../tests/README.md#redis-scenarios) for phpredis
interoperability checks and standalone, TLS, Sentinel, and cluster fixtures.
