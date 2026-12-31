# Use AMQP with php-rs

The built-in AMQP extension targets PECL `amqp` 2.3.0. It speaks AMQP 0-9-1
with a pure-Rust client in `builtins/amqp/proto`. TLS uses the engine OpenSSL
stack when the `native-openssl` feature is enabled. The extension is not
built on WASI.

## Enable the extension

Build `php-cli` with the `ext-amqp` Cargo feature:

```sh
cargo build --release --locked -p php-cli --features ext-amqp
export PATH="$PWD/target/release:$PATH"
php-rs -n --ri amqp
```

## Connect, declare and publish

```php
<?php
$cnn = new AMQPConnection([
    'host' => '127.0.0.1',
    'port' => 5672,
    'login' => 'guest',
    'password' => 'guest',
    'vhost' => '/',
]);
$cnn->connect();

$ch = new AMQPChannel($cnn);
$ex = new AMQPExchange($ch);
$ex->setName('events');
$ex->setType(AMQP_EX_TYPE_FANOUT);
$ex->declareExchange();

$queue = new AMQPQueue($ch);
$queue->setName('events.q');
$queue->declareQueue();
$queue->bind('events', '');

$ex->publish('hello', '', AMQP_NOPARAM, [
    'content_type' => 'text/plain',
    'delivery_mode' => AMQP_DELIVERY_MODE_PERSISTENT,
]);

$envelope = $queue->get();
if ($envelope) {
    echo $envelope->getBody(), PHP_EOL;
    $queue->ack($envelope->getDeliveryTag());
}

$cnn->disconnect();
```

`AMQPQueue::consume()` invokes a callback with the envelope and queue.
Returning `false` stops the loop. `AMQP_AUTOACK`, `AMQP_JUST_CONSUME` and
`AMQP_NB_CONSUME` match the PECL flags.

Publisher confirms use `AMQPChannel::confirmSelect()` and
`waitForConfirm()`. Transactions use `startTransaction()`,
`commitTransaction()` and `rollbackTransaction()`.

TLS starts only when `cacert` or `default_ca` is set, matching PECL. Port
5671 alone does not enable TLS. A client certificate or key without a CA
is rejected. `verify=false` disables both peer and hostname checks. CA,
certificate and key paths are resolved against the VM cwd and checked
against `open_basedir` and the sandbox filesystem policy. Connecting also
calls the sandbox network check.

Persistent connections are pooled by the same key PECL uses. Destroying
the connection object or ending the request returns a live persistent
socket to the pool after closing its channels. `pdisconnect()` removes
the pooled connection. A second `pconnect()` to an in-use key throws.

Heartbeats are sent while the client is blocked in a read, and a peer
that stays silent for twice the negotiated interval is treated as dead.
Idle scripts do not run a background timer.

`AMQPConnectionIO::getStream()` returns a stream for `stream_select()` and
event loops. Reading, writing and reconfiguring that stream is refused, so
the client keeps sole ownership of the protocol traffic.

## Known differences

- Each login handshake step is limited to 12 seconds, the librabbitmq
  default. A shorter `rpc_timeout` or `read_timeout` also applies to the
  handshake.
- The client is implemented in Rust. `phpinfo()` reports
  `pure-rust (0.18 compatible)` instead of a librabbitmq version string.
- TLS client certificates and CA files are supported when OpenSSL is
  available. Builds without `native-openssl` reject TLS connection attempts.
- The list of persistent connections returned by `get_resources()` does not
  include an `AMQP Connection Resource` entry.
- Exact broker error text can differ from librabbitmq wording. Exception
  classes and method outcomes follow the PECL API.
- Live PHPT coverage from upstream expects `PHP_AMQP_HOST`. The repository's
  regression cases in `crates/php-cli/tests/compat/amqp.rs` need no broker.
