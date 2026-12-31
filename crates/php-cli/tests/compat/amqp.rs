//! Observations from PHP 8.5 with the amqp 2.3.0 extension under -n.

#[test]
fn connection_offline() {
    super::Case::new(
        "amqp/connection_offline.php",
        r#"<?php
$cnn = new AMQPConnection();
var_dump($cnn->getHost(), $cnn->getPort(), $cnn->getLogin(), $cnn->getVhost());
var_dump($cnn->isConnected(), $cnn->isPersistent());
var_dump($cnn->getReadTimeout(), $cnn->getMaxChannels(), $cnn->getMaxFrameSize());
$cnn->setHost("127.0.0.1");
$cnn->setPort(5672);
var_dump($cnn->getHost(), $cnn->getPort());

try {
    $cnn->setPort(0);
} catch (AMQPConnectionException $e) {
    echo $e->getMessage(), "\n";
}

try {
    new AMQPChannel($cnn);
} catch (AMQPConnectionException $e) {
    echo $e->getMessage(), "\n";
}

var_dump(ini_get("amqp.prefetch_count"), ini_get("amqp.auto_ack"));
"#,
    )
    .check(
        r#"string(9) "localhost"
int(5672)
string(5) "guest"
string(1) "/"
bool(false)
bool(false)
float(0)
int(256)
int(131072)
string(9) "127.0.0.1"
int(5672)
Parameter 'port' must be a valid port number between 1 and 65535.
Could not create channel. No connection available.
string(1) "3"
string(1) "0"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn constants() {
    super::Case::new(
        "amqp/constants.php",
        r#"<?php
var_dump(AMQP_EXTENSION_VERSION);
var_dump(AMQP_EXTENSION_VERSION_MAJOR);
var_dump(AMQP_EXTENSION_VERSION_MINOR);
var_dump(AMQP_EXTENSION_VERSION_PATCH);
var_dump(AMQP_NOPARAM, AMQP_DURABLE, AMQP_AUTOACK, AMQP_NB_CONSUME);
var_dump(AMQP_EX_TYPE_DIRECT, AMQP_EX_TYPE_TOPIC);
var_dump(PHP_AMQP_MAX_CHANNELS);
var_dump(AMQP_DELIVERY_MODE_PERSISTENT);
"#,
    )
    .check(
        r#"string(5) "2.3.0"
int(2)
int(3)
int(0)
int(0)
int(2)
int(128)
int(32768)
string(6) "direct"
string(5) "topic"
int(256)
int(2)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn properties() {
    super::Case::new("amqp/properties.php", r#"<?php
$props = new AMQPBasicProperties();
var_dump($props->getContentType(), $props->getDeliveryMode(), $props->getPriority(), $props->getHeaders());

$props = new AMQPBasicProperties(
    "text/plain",
    "utf-8",
    ["k" => "v"],
    2,
    5,
    "cid",
    "reply",
    "1000",
    "mid",
    99,
    "type",
    "user",
    "app",
    "cluster"
);
var_dump($props->getContentType(), $props->getHeaders(), $props->getDeliveryMode(), $props->getTimestamp());

$env = new AMQPEnvelope();
var_dump($env->getBody(), $env->getRoutingKey(), $env->isRedelivery(), $env->hasHeader("missing"));
"#)
        .check(r#"NULL
int(1)
int(0)
array(0) {
}
string(10) "text/plain"
array(1) {
  ["k"]=>
  string(1) "v"
}
int(2)
int(99)
string(0) ""
string(0) ""
bool(false)
bool(false)
"#.as_bytes(), 0);
}

#[test]
fn serialize_denied() {
    super::Case::new(
        "amqp/serialize_denied.php",
        r#"<?php
try {
    serialize(new AMQPConnection(['password' => 'secret']));
} catch (Exception $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
"#,
    )
    .check(
        r#"Exception: Serialization of 'AMQPConnection' is not allowed
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn subclass_stalled() {
    super::Case::new(
        "amqp/subclass_stalled.php",
        r#"<?php
class ConnectionMock extends AMQPConnection {
    public function __construct(array $credentials = []) {}
}

class ChannelMock extends AMQPChannel {
    public function __construct(AMQPConnection $amqp_connection) {}
}

class ExchangeMock extends AMQPExchange {
    public function __construct(AMQPChannel $amqp_channel) {}
}

$e = new ExchangeMock(new ChannelMock(new ConnectionMock()));
try {
    $e->declareExchange();
} catch (Exception $ex) {
    echo get_class($ex), ': ', $ex->getMessage(), "\n";
}
"#,
    )
    .check(
        r#"AMQPChannelException: Could not declare exchange. Stale reference to the channel object.
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn values() {
    super::Case::new(
        "amqp/values.php",
        r#"<?php
$decimal = new AMQPDecimal(1, 2);
var_dump($decimal->getExponent(), $decimal->getSignificand());
var_dump($decimal === $decimal->toAmqpValue());
var_dump($decimal instanceof AMQPValue);

try {
    new AMQPDecimal(-1, 1);
} catch (AMQPValueException $e) {
    echo $e->getMessage(), "\n";
}

$timestamp = new AMQPTimestamp(100000.1);
var_dump($timestamp->getTimestamp(), (string) $timestamp);
var_dump($timestamp instanceof AMQPValue);

try {
    new AMQPTimestamp(-1);
} catch (AMQPValueException $e) {
    echo $e->getMessage(), "\n";
}
"#,
    )
    .check(
        r#"int(1)
int(2)
bool(true)
bool(true)
Decimal exponent value must be unsigned.
float(100000)
string(6) "100000"
bool(true)
The timestamp parameter must be greater than 0.
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn verify_and_timeouts() {
    super::Case::new(
        "amqp/verify_and_timeouts.php",
        r#"<?php
foreach (['true', 'OFF', 'Yes', '0', true, false] as $v) {
    var_dump((new AMQPConnection(['verify' => $v]))->getVerify());
}

foreach ([['verify' => 'maybe'], ['sasl_method' => 7], ['read_timeout' => INF]] as $option) {
    try {
        new AMQPConnection($option);
        echo "accepted\n";
    } catch (AMQPConnectionException $e) {
        echo "rejected\n";
    }
}

$cnn = new AMQPConnection();
try {
    $cnn->setReadTimeout(-1);
} catch (AMQPConnectionException $e) {
    echo $e->getMessage(), "\n";
}
"#,
    )
    .check(
        r#"bool(true)
bool(false)
bool(true)
bool(false)
bool(true)
bool(false)
rejected
rejected
rejected
Parameter 'readTimeout' must be greater than or equal to zero.
"#
        .as_bytes(),
        0,
    );
}
