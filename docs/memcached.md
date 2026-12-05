# Use Memcached with php-rs

The built-in Memcached extension targets PECL Memcached 3.3.0. It provides
`Memcached` and `MemcachedException`, supports the ASCII and binary protocols,
and can store PHP sessions in an external Memcached server.

## Enable the extension

The full [native releases](releases.md) include Memcached. To enable it in a
source build, install the [build dependencies](build.md) and run these commands
from the repository root.

```sh
cargo build --release --locked -p php-cli --features ext-memcached
export PATH="$PWD/target/release:$PATH"
php-rs -n --ri memcached
```

## Store and retrieve a value

Use a Memcached server on `127.0.0.1:11211`. If you need a local instance,
start one in another terminal.

```sh
docker run --rm -p 127.0.0.1:11211:11211 memcached:alpine
```

Save this script as `cache.php`. It writes a value with a 60-second expiration
and reads it back using a prefixed key.

```php
<?php
$port = (int) (getenv('MEMCACHED_PORT') ?: 11211);
$cache = new Memcached();
$cache->setOption(Memcached::OPT_PREFIX_KEY, 'php-rs:demo:');
$cache->addServer('127.0.0.1', $port);

$key = bin2hex(random_bytes(8));
if (!$cache->set($key, 'hello', 60)) {
    throw new RuntimeException($cache->getResultMessage());
}

$message = $cache->get($key);
if ($cache->getResultCode() !== Memcached::RES_SUCCESS) {
    throw new RuntimeException($cache->getResultMessage());
}
echo $message, PHP_EOL;
```

Run `php-rs -n cache.php`. It prints `hello`. Set `MEMCACHED_PORT` if you
mapped Memcached to a different port. Check `getResultCode()` to distinguish a
cache miss (`RES_NOTFOUND`) from a stored boolean `false` (`RES_SUCCESS`).

Before adding servers, set `Memcached::OPT_BINARY_PROTOCOL` to `true` if you
want to use the binary protocol. For multiple values, use `setMulti()` and
`getMulti()`, or `getDelayed()` followed by `fetch()` or `fetchAll()`. To
replace a value only if it is unchanged, read it with
`get($key, null, Memcached::GET_EXTENDED)` and pass the returned `cas` token
to `cas()`. Set `Memcached::OPT_COMPRESSION` to `false` before using
`append()` or `prepend()`.

## Store PHP sessions in Memcached

Configure the `memcached` session handler and set `session.save_path` to
`host:port`. The handler uses the binary protocol by default. Use a server that
accepts binary connections or set `memcached.sess_binary_protocol=0` for an
ASCII-only server.

Save this script as `session.php`.

```php
<?php
$port = (int) (getenv('MEMCACHED_PORT') ?: 11211);
ini_set('session.save_handler', 'memcached');
ini_set('session.save_path', '127.0.0.1:' . $port);

session_id(bin2hex(random_bytes(16)));
session_start();
$_SESSION['message'] = 'stored in Memcached';
session_write_close();

session_start();
$message = $_SESSION['message'];
session_destroy();
echo $message, PHP_EOL;
```

Run `php-rs -n session.php`. It prints `stored in Memcached` after reading the
session back and deleting it. Session locking is enabled by default. Use
`memcached.sess_prefix` to select the key prefix for an application. The
default is `memc.sess.key.`.
