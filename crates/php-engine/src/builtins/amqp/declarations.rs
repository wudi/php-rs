//! Class, constant and INI declarations for PECL amqp 2.3.0.

use crate::builtins::ext_kit::ini;
use crate::extension::{
    ClassDefinition, ConstantDefinition, ConstantValue, IniAccess, IniDefinition, IniModify,
    IniStage,
};
use crate::vm::{Vm, ops};

use super::helpers::{
    MAX_CREDENTIALS, MAX_IDENTIFIER, flags, getter, parse_int, parse_verify, setter, valid_timeout,
};
use super::{channel, connection, entity, envelope, events, exchange, io, queue, values};

const fn int_const(name: &'static str, value: i64) -> ConstantDefinition {
    ConstantDefinition {
        name,
        value: ConstantValue::Integer(value),
    }
}
const fn str_const(name: &'static str, value: &'static [u8]) -> ConstantDefinition {
    ConstantDefinition {
        name,
        value: ConstantValue::Bytes(value),
    }
}

pub(super) const CONSTANTS: &[ConstantDefinition] = &[
    str_const("AMQP_EXTENSION_VERSION", b"2.3.0"),
    int_const("AMQP_EXTENSION_VERSION_MAJOR", 2),
    int_const("AMQP_EXTENSION_VERSION_MINOR", 3),
    int_const("AMQP_EXTENSION_VERSION_PATCH", 0),
    str_const("AMQP_EXTENSION_VERSION_EXTRA", b""),
    int_const("AMQP_EXTENSION_VERSION_ID", 20300),
    int_const("AMQP_NOPARAM", 0),
    int_const("AMQP_JUST_CONSUME", flags::JUST_CONSUME),
    int_const("AMQP_DURABLE", flags::DURABLE),
    int_const("AMQP_PASSIVE", flags::PASSIVE),
    int_const("AMQP_EXCLUSIVE", flags::EXCLUSIVE),
    int_const("AMQP_AUTODELETE", flags::AUTODELETE),
    int_const("AMQP_INTERNAL", flags::INTERNAL),
    int_const("AMQP_NOLOCAL", flags::NOLOCAL),
    int_const("AMQP_AUTOACK", flags::AUTOACK),
    int_const("AMQP_IFEMPTY", flags::IFEMPTY),
    int_const("AMQP_IFUNUSED", flags::IFUNUSED),
    int_const("AMQP_MANDATORY", flags::MANDATORY),
    int_const("AMQP_IMMEDIATE", flags::IMMEDIATE),
    int_const("AMQP_MULTIPLE", flags::MULTIPLE),
    int_const("AMQP_NOWAIT", 8192),
    int_const("AMQP_REQUEUE", flags::REQUEUE),
    int_const("AMQP_NB_CONSUME", flags::NB_CONSUME),
    str_const("AMQP_EX_TYPE_DIRECT", b"direct"),
    str_const("AMQP_EX_TYPE_FANOUT", b"fanout"),
    str_const("AMQP_EX_TYPE_TOPIC", b"topic"),
    str_const("AMQP_EX_TYPE_HEADERS", b"headers"),
    int_const("AMQP_OS_SOCKET_TIMEOUT_ERRNO", 536870947),
    int_const("PHP_AMQP_MAX_CHANNELS", 256),
    int_const("AMQP_SASL_METHOD_PLAIN", 0),
    int_const("AMQP_SASL_METHOD_EXTERNAL", 1),
    int_const("AMQP_DELIVERY_MODE_TRANSIENT", 1),
    int_const("AMQP_DELIVERY_MODE_PERSISTENT", 2),
];

const fn ini_checked(
    name: &'static str,
    default: &'static str,
    on_modify: IniModify,
) -> IniDefinition {
    IniDefinition {
        on_modify: Some(on_modify),
        ..ini(name, default, IniAccess::ALL)
    }
}

fn length<const MAX: usize>(
    _: &mut Vm,
    _: &'static str,
    value: Option<&[u8]>,
    _: IniStage,
) -> bool {
    value.is_none_or(|v| (1..=MAX).contains(&v.len()))
}

fn range<const MIN: i64, const MAX: i64>(
    _: &mut Vm,
    _: &'static str,
    value: Option<&[u8]>,
    _: IniStage,
) -> bool {
    let n = value.map_or(0, |v| crate::builtins::ini_config::parse_quantity(v).0);
    (MIN..=MAX).contains(&n)
}

fn modify_timeout(_: &mut Vm, _: &'static str, value: Option<&[u8]>, _: IniStage) -> bool {
    valid_timeout(ops::strtod_prefix(value.unwrap_or_default()).0)
}

fn modify_verify(_: &mut Vm, _: &'static str, value: Option<&[u8]>, _: IniStage) -> bool {
    value.and_then(parse_verify).is_some()
}

fn modify_sasl(_: &mut Vm, _: &'static str, value: Option<&[u8]>, _: IniStage) -> bool {
    matches!(value.and_then(parse_int), Some(0 | 1))
}

pub(super) const INI: &[IniDefinition] = &[
    ini_checked("amqp.host", "localhost", length::<MAX_IDENTIFIER>),
    ini_checked("amqp.vhost", "/", length::<MAX_IDENTIFIER>),
    ini_checked("amqp.port", "5672", range::<1, 65535>),
    ini_checked("amqp.timeout", "", modify_timeout),
    ini_checked("amqp.read_timeout", "0", modify_timeout),
    ini_checked("amqp.write_timeout", "0", modify_timeout),
    ini_checked("amqp.connect_timeout", "0", modify_timeout),
    ini_checked("amqp.rpc_timeout", "0", modify_timeout),
    ini_checked("amqp.login", "guest", length::<MAX_CREDENTIALS>),
    ini_checked("amqp.password", "guest", length::<MAX_CREDENTIALS>),
    ini("amqp.auto_ack", "0", IniAccess::ALL),
    ini_checked("amqp.prefetch_count", "3", range::<0, 65535>),
    ini_checked("amqp.prefetch_size", "0", range::<0, 4_294_967_295>),
    ini_checked("amqp.global_prefetch_count", "0", range::<0, 65535>),
    ini_checked("amqp.global_prefetch_size", "0", range::<0, 4_294_967_295>),
    ini_checked("amqp.channel_max", "256", range::<1, 256>),
    ini_checked("amqp.frame_max", "131072", range::<1, { i32::MAX as i64 }>),
    ini_checked("amqp.heartbeat", "0", range::<0, { i32::MAX as i64 }>),
    ini("amqp.cacert", "", IniAccess::ALL),
    ini("amqp.cert", "", IniAccess::ALL),
    ini("amqp.key", "", IniAccess::ALL),
    ini_checked("amqp.verify", "1", modify_verify),
    ini("amqp.default_ca", "0", IniAccess::ALL),
    ini_checked("amqp.sasl_method", "0", modify_sasl),
    ini("amqp.serialization_depth", "128", IniAccess::ALL),
    ini("amqp.deserialization_depth", "128", IniAccess::ALL),
];

pub(super) const CLASSES: &[ClassDefinition] = &[
    ext_class!(
        "AMQPException",
        "amqpexception",
        "class AMQPException extends Exception {}",
        []
    ),
    ext_class!(
        "AMQPConnectionException",
        "amqpconnectionexception",
        "class AMQPConnectionException extends AMQPException {}",
        []
    ),
    ext_class!(
        "AMQPChannelException",
        "amqpchannelexception",
        "class AMQPChannelException extends AMQPException {}",
        []
    ),
    ext_class!(
        "AMQPExchangeException",
        "amqpexchangeexception",
        "class AMQPExchangeException extends AMQPException {}",
        []
    ),
    ext_class!(
        "AMQPQueueException",
        "amqpqueueexception",
        "class AMQPQueueException extends AMQPException {}",
        []
    ),
    ext_class!(
        "AMQPValueException",
        "amqpvalueexception",
        "class AMQPValueException extends AMQPException {}",
        []
    ),
    ext_class!(
        "AMQPEnvelopeException",
        "amqpenvelopeexception",
        "class AMQPEnvelopeException extends AMQPException { private AMQPEnvelope $envelope; public function getEnvelope(): AMQPEnvelope {} }",
        [
            "getenvelope" => getter!("envelope"),
        ]
    ),
    ext_class!(
        "AMQPValue",
        "amqpvalue",
        "interface AMQPValue { public function toAmqpValue(); }",
        []
    ),
    ext_class!(
        "AMQPDecimal",
        "amqpdecimal",
        r#"final readonly class AMQPDecimal implements AMQPValue {
            public const int EXPONENT_MIN = 0;
            public const int EXPONENT_MAX = 255;
            public const int SIGNIFICAND_MIN = 0;
            public const int SIGNIFICAND_MAX = 4294967295;
            private int $exponent;
            private int $significand;
            public function __construct(int $exponent, int $significand) {}
            public function getExponent(): int {}
            public function getSignificand(): int {}
            public function toAmqpValue() {}
        }"#,
        [
            "__construct" => values::decimal_construct,
            "getexponent" => getter!("exponent"),
            "getsignificand" => getter!("significand"),
            "toamqpvalue" => values::to_amqp_value,
        ], no_clone: true
    ),
    ext_class!(
        "AMQPTimestamp",
        "amqptimestamp",
        r#"final readonly class AMQPTimestamp implements AMQPValue {
            public const float MIN = 0.0;
            public const float MAX = 18446744073709551616;
            private float $timestamp;
            public function __construct(float $timestamp) {}
            public function __toString(): string {}
            public function getTimestamp(): float {}
            public function toAmqpValue() {}
        }"#,
        [
            "__construct" => values::timestamp_construct,
            "__tostring" => values::timestamp_to_string,
            "gettimestamp" => getter!("timestamp"),
            "toamqpvalue" => values::to_amqp_value,
        ], no_clone: true
    ),
    ext_class!(
        "AMQPBasicProperties",
        "amqpbasicproperties",
        r#"class AMQPBasicProperties {
            private ?string $contentType = null;
            private ?string $contentEncoding = null;
            private array $headers = [];
            private int $deliveryMode = 1;
            private int $priority = 0;
            private ?string $correlationId = null;
            private ?string $replyTo = null;
            private ?string $expiration = null;
            private ?string $messageId = null;
            private ?int $timestamp = null;
            private ?string $type = null;
            private ?string $userId = null;
            private ?string $appId = null;
            private ?string $clusterId = null;
            public function __construct(?string $contentType = null, ?string $contentEncoding = null, array $headers = [], int $deliveryMode = 1, int $priority = 0, ?string $correlationId = null, ?string $replyTo = null, ?string $expiration = null, ?string $messageId = null, ?int $timestamp = null, ?string $type = null, ?string $userId = null, ?string $appId = null, ?string $clusterId = null) {}
            public function getContentType(): ?string {}
            public function getContentEncoding(): ?string {}
            public function getHeaders(): array {}
            public function getDeliveryMode(): int {}
            public function getPriority(): int {}
            public function getCorrelationId(): ?string {}
            public function getReplyTo(): ?string {}
            public function getExpiration(): ?string {}
            public function getMessageId(): ?string {}
            public function getTimestamp(): ?int {}
            public function getType(): ?string {}
            public function getUserId(): ?string {}
            public function getAppId(): ?string {}
            public function getClusterId(): ?string {}
        }"#,
        [
            "__construct" => envelope::props_construct,
            "getcontenttype" => getter!("contentType"),
            "getcontentencoding" => getter!("contentEncoding"),
            "getheaders" => getter!("headers"),
            "getdeliverymode" => getter!("deliveryMode"),
            "getpriority" => getter!("priority"),
            "getcorrelationid" => getter!("correlationId"),
            "getreplyto" => getter!("replyTo"),
            "getexpiration" => getter!("expiration"),
            "getmessageid" => getter!("messageId"),
            "gettimestamp" => getter!("timestamp"),
            "gettype" => getter!("type"),
            "getuserid" => getter!("userId"),
            "getappid" => getter!("appId"),
            "getclusterid" => getter!("clusterId"),
        ]
    ),
    ext_class!(
        "AMQPEnvelope",
        "amqpenvelope",
        r#"class AMQPEnvelope extends AMQPBasicProperties {
            private string $body = '';
            private ?string $consumerTag = null;
            private ?int $deliveryTag = null;
            private bool $isRedelivery = false;
            private ?string $exchangeName = null;
            private string $routingKey = '';
            public function __construct() {}
            public function getBody(): string {}
            public function getRoutingKey(): string {}
            public function getConsumerTag(): ?string {}
            public function getDeliveryTag(): ?int {}
            public function getExchangeName(): ?string {}
            public function isRedelivery(): bool {}
            public function getHeader(string $headerName) {}
            public function hasHeader(string $headerName): bool {}
        }"#,
        [
            "__construct" => envelope::envelope_construct,
            "getbody" => getter!("body"),
            "getroutingkey" => getter!("routingKey"),
            "getconsumertag" => getter!("consumerTag"),
            "getdeliverytag" => getter!("deliveryTag"),
            "getexchangename" => getter!("exchangeName"),
            "isredelivery" => getter!("isRedelivery"),
            "getheader" => envelope::get_header,
            "hasheader" => envelope::has_header,
        ]
    ),
    ext_class!(
        "AMQPConnection",
        "amqpconnection",
        r#"/** @not-serializable */
        class AMQPConnection {
            private string $login;
            private string $password;
            private string $host;
            private string $vhost;
            private int $port;
            private float $readTimeout;
            private float $writeTimeout;
            private float $connectTimeout;
            private float $rpcTimeout;
            private int $frameMax;
            private int $channelMax;
            private int $heartbeat;
            private ?string $cacert;
            private ?string $key;
            private ?string $cert;
            private bool $verify = true;
            private bool $defaultCa = false;
            private int $saslMethod = 0;
            private ?string $connectionName;
            public function __construct(array $credentials = []) {}
            public function isConnected(): bool {}
            public function isPersistent(): bool {}
            public function connect(): void {}
            public function disconnect(): void {}
            public function reconnect(): void {}
            public function pconnect(): void {}
            public function pdisconnect(): void {}
            public function preconnect(): void {}
            public function getHost(): string {}
            public function getLogin(): string {}
            public function getPassword(): string {}
            public function getPort(): int {}
            public function getVhost(): string {}
            public function setHost(string $host): void {}
            public function setLogin(string $login): void {}
            public function setPassword(string $password): void {}
            public function setPort(int $port): void {}
            public function setVhost(string $vhost): void {}
            public function setTimeout(float $timeout): void {}
            public function getTimeout(): float {}
            public function setReadTimeout(float $timeout): void {}
            public function getReadTimeout(): float {}
            public function setWriteTimeout(float $timeout): void {}
            public function getWriteTimeout(): float {}
            public function getConnectTimeout(): float {}
            public function setRpcTimeout(float $timeout): void {}
            public function getRpcTimeout(): float {}
            public function getUsedChannels(): int {}
            public function getMaxChannels(): int {}
            public function getMaxFrameSize(): int {}
            public function getHeartbeatInterval(): int {}
            public function getCACert(): ?string {}
            public function setCACert(?string $cacert): void {}
            public function getCert(): ?string {}
            public function setCert(?string $cert): void {}
            public function getKey(): ?string {}
            public function setKey(?string $key): void {}
            public function getVerify(): bool {}
            public function setVerify(bool $verify): void {}
            public function isDefaultCaEnabled(): bool {}
            public function enableDefaultCa(): void {}
            public function disableDefaultCa(): void {}
            public function setSaslMethod(int $saslMethod): void {}
            public function getSaslMethod(): int {}
            public function setConnectionName(?string $connectionName): void {}
            public function getConnectionName(): ?string {}
            public function io(): AMQPConnectionIO {}
        }"#,
        [
            "__construct" => connection::construct,
            "isconnected" => connection::is_connected,
            "ispersistent" => connection::is_persistent,
            "connect" => connection::connect,
            "disconnect" => connection::disconnect,
            "reconnect" => connection::reconnect,
            "pconnect" => connection::pconnect,
            "pdisconnect" => connection::pdisconnect,
            "preconnect" => connection::preconnect,
            "sethost" => connection::set_host,
            "setlogin" => connection::set_login,
            "setpassword" => connection::set_password,
            "setport" => connection::set_port,
            "setvhost" => connection::set_vhost,
            "settimeout" => connection::set_timeout,
            "gettimeout" => connection::get_timeout,
            "setreadtimeout" => connection::set_read_timeout,
            "setwritetimeout" => connection::set_write_timeout,
            "setrpctimeout" => connection::set_rpc_timeout,
            "getusedchannels" => connection::get_used_channels,
            "getmaxchannels" => connection::get_max_channels,
            "enabledefaultca" => connection::enable_default_ca,
            "disabledefaultca" => connection::disable_default_ca,
            "io" => connection::io,
            "getmaxframesize" => connection::get_max_frame,
            "getheartbeatinterval" => connection::get_heartbeat,
            "setsaslmethod" => connection::set_sasl,
            "gethost" => getter!("host"),
            "getlogin" => getter!("login"),
            "getpassword" => getter!("password"),
            "getport" => getter!("port"),
            "getvhost" => getter!("vhost"),
            "getreadtimeout" => getter!("readTimeout"),
            "getwritetimeout" => getter!("writeTimeout"),
            "getconnecttimeout" => getter!("connectTimeout"),
            "getrpctimeout" => getter!("rpcTimeout"),
            "getcacert" => getter!("cacert"),
            "getcert" => getter!("cert"),
            "getkey" => getter!("key"),
            "getverify" => getter!("verify"),
            "getsaslmethod" => getter!("saslMethod"),
            "getconnectionname" => getter!("connectionName"),
            "isdefaultcaenabled" => getter!("defaultCa"),
            "setcacert" => setter!("cacert"),
            "setcert" => setter!("cert"),
            "setkey" => setter!("key"),
            "setverify" => setter!("verify"),
            "setconnectionname" => setter!("connectionName"),
        ], create: Some(connection::create), no_clone: true
    ),
    ext_class!(
        "AMQPConnectionIO",
        "amqpconnectionio",
        r#"/** @not-serializable */
        final class AMQPConnectionIO {
            private AMQPConnection $connection;
            private function __construct() {}
            public function getStream() {}
            public function hasBufferedInput(): bool {}
            public function sendHeartbeat(): void {}
        }"#,
        [
            "__construct" => io::construct,
            "getstream" => io::get_stream,
            "hasbufferedinput" => io::has_buffered_input,
            "sendheartbeat" => io::send_heartbeat,
        ],
        no_new: true,
        no_clone: true,
        ctor_error: Some("Cannot directly construct AMQPConnectionIO, use AMQPConnection::io() instead")
    ),
    ext_class!(
        "AMQPChannel",
        "amqpchannel",
        r#"/** @not-serializable */
        class AMQPChannel {
            private AMQPConnection $connection;
            private ?int $prefetchCount = null;
            private ?int $prefetchSize;
            private ?int $globalPrefetchCount;
            private ?int $globalPrefetchSize;
            private array $consumers = [];
            public function __construct(AMQPConnection $connection) {}
            public function commitTransaction(): void {}
            public function isConnected(): bool {}
            public function close(): void {}
            public function getChannelId(): int {}
            public function qos(int $size, int $count, bool $global = false): void {}
            public function rollbackTransaction(): void {}
            public function setPrefetchCount(int $count): void {}
            public function getPrefetchCount(): int {}
            public function setPrefetchSize(int $size): void {}
            public function getPrefetchSize(): int {}
            public function setGlobalPrefetchCount(int $count): void {}
            public function getGlobalPrefetchCount(): int {}
            public function setGlobalPrefetchSize(int $size): void {}
            public function getGlobalPrefetchSize(): int {}
            public function startTransaction(): void {}
            public function getConnection(): AMQPConnection {}
            public function basicRecover(bool $requeue = true): void {}
            public function confirmSelect(): void {}
            public function setConfirmCallback(?callable $ackCallback, ?callable $nackCallback = null): void {}
            public function waitForConfirm(float $timeout = 0.0): void {}
            public function setReturnCallback(?callable $returnCallback): void {}
            public function waitForBasicReturn(float $timeout = 0.0): void {}
            public function getConsumers(): array {}
        }"#,
        [
            "__construct" => channel::construct,
            "committransaction" => channel::commit_transaction,
            "isconnected" => channel::is_connected,
            "close" => channel::close,
            "getchannelid" => channel::get_channel_id,
            "qos" => channel::qos,
            "rollbacktransaction" => channel::rollback_transaction,
            "setprefetchcount" => channel::set_prefetch_count,
            "setprefetchsize" => channel::set_prefetch_size,
            "setglobalprefetchcount" => channel::set_global_prefetch_count,
            "setglobalprefetchsize" => channel::set_global_prefetch_size,
            "starttransaction" => channel::start_transaction,
            "basicrecover" => channel::basic_recover,
            "confirmselect" => channel::confirm_select,
            "setconfirmcallback" => events::set_confirm_callback,
            "waitforconfirm" => events::wait_for_confirm,
            "setreturncallback" => events::set_return_callback,
            "waitforbasicreturn" => events::wait_for_return,
            "getprefetchcount" => getter!("prefetchCount"),
            "getprefetchsize" => getter!("prefetchSize"),
            "getglobalprefetchcount" => getter!("globalPrefetchCount"),
            "getglobalprefetchsize" => getter!("globalPrefetchSize"),
            "getconnection" => getter!("connection"),
            "getconsumers" => getter!("consumers"),
        ], create: Some(channel::create), no_clone: true
    ),
    ext_class!(
        "AMQPExchange",
        "amqpexchange",
        r#"class AMQPExchange {
            private AMQPConnection $connection;
            private AMQPChannel $channel;
            private ?string $name = null;
            private ?string $type = null;
            private bool $passive = false;
            private bool $durable = false;
            private bool $autoDelete = false;
            private bool $internal = false;
            private array $arguments = [];
            public function __construct(AMQPChannel $channel) {}
            public function bind(string $exchangeName, ?string $routingKey = null, array $arguments = []): void {}
            public function unbind(string $exchangeName, ?string $routingKey = null, array $arguments = []): void {}
            public function declareExchange(): void {}
            public function declare(): void {}
            public function delete(?string $exchangeName = null, ?int $flags = null): void {}
            public function getArgument(string $argumentName) {}
            public function hasArgument(string $argumentName): bool {}
            public function getArguments(): array {}
            public function getFlags(): int {}
            public function getName(): ?string {}
            public function getType(): ?string {}
            public function publish(string $message, ?string $routingKey = null, ?int $flags = null, array $headers = []): void {}
            public function setArgument(string $argumentName, $argumentValue): void {}
            public function removeArgument(string $argumentName): void {}
            public function setArguments(array $arguments): void {}
            public function setFlags(?int $flags): void {}
            public function setName(?string $exchangeName): void {}
            public function setType(?string $exchangeType): void {}
            public function getChannel(): AMQPChannel {}
            public function getConnection(): AMQPConnection {}
        }"#,
        [
            "__construct" => exchange::construct,
            "bind" => exchange::bind,
            "unbind" => exchange::unbind,
            "declare" => exchange::declare,
            "delete" => exchange::delete,
            "getargument" => exchange::get_argument,
            "getflags" => exchange::get_flags,
            "setargument" => exchange::set_argument,
            "setflags" => exchange::set_flags,
            "setname" => exchange::set_name,
            "getname" => entity::get_name,
            "hasargument" => entity::has_argument,
            "removeargument" => entity::remove_argument,
            "getarguments" => getter!("arguments"),
            "getchannel" => getter!("channel"),
            "getconnection" => getter!("connection"),
            "setarguments" => setter!("arguments"),
            "declareexchange" => exchange::declare,
            "gettype" => exchange::get_type,
            "settype" => exchange::set_type,
            "publish" => exchange::publish,
        ], no_clone: true
    ),
    ext_class!(
        "AMQPQueue",
        "amqpqueue",
        r#"class AMQPQueue {
            private AMQPConnection $connection;
            private AMQPChannel $channel;
            private ?string $name = null;
            private ?string $consumerTag = null;
            private bool $passive = false;
            private bool $durable = false;
            private bool $exclusive = false;
            private bool $autoDelete = true;
            private array $arguments = [];
            public function __construct(AMQPChannel $channel) {}
            public function ack(int $deliveryTag, ?int $flags = null): void {}
            public function bind(string $exchangeName, ?string $routingKey = null, array $arguments = []): void {}
            public function cancel(string $consumerTag = ''): void {}
            public function consume(?callable $callback = null, ?int $flags = null, ?string $consumerTag = null): void {}
            public function declareQueue(): int {}
            public function declare(): int {}
            public function delete(?int $flags = null): int {}
            public function get(?int $flags = null): ?AMQPEnvelope {}
            public function getFlags(): int {}
            public function getName(): ?string {}
            public function nack(int $deliveryTag, ?int $flags = null): void {}
            public function reject(int $deliveryTag, ?int $flags = null): void {}
            public function recover(bool $requeue = true): void {}
            public function purge(): int {}
            public function getArgument(string $argumentName) {}
            public function setArgument(string $argumentName, $argumentValue): void {}
            public function removeArgument(string $argumentName): void {}
            public function setArguments(array $arguments): void {}
            public function getArguments(): array {}
            public function hasArgument(string $argumentName): bool {}
            public function setFlags(?int $flags): void {}
            public function setName(string $name): void {}
            public function unbind(string $exchangeName, ?string $routingKey = null, array $arguments = []): void {}
            public function getChannel(): AMQPChannel {}
            public function getConnection(): AMQPConnection {}
            public function getConsumerTag(): ?string {}
        }"#,
        [
            "__construct" => queue::construct,
            "bind" => queue::bind,
            "unbind" => queue::unbind,
            "declare" => queue::declare,
            "delete" => queue::delete,
            "getargument" => queue::get_argument,
            "getflags" => queue::get_flags,
            "setargument" => queue::set_argument,
            "setflags" => queue::set_flags,
            "setname" => queue::set_name,
            "getname" => entity::get_name,
            "hasargument" => entity::has_argument,
            "removeargument" => entity::remove_argument,
            "getarguments" => getter!("arguments"),
            "getchannel" => getter!("channel"),
            "getconnection" => getter!("connection"),
            "setarguments" => setter!("arguments"),
            "declarequeue" => queue::declare,
            "ack" => queue::ack,
            "cancel" => queue::cancel,
            "consume" => queue::consume,
            "get" => queue::get,
            "nack" => queue::nack,
            "reject" => queue::reject,
            "recover" => queue::recover,
            "purge" => queue::purge,
            "getconsumertag" => getter!("consumerTag"),
        ], no_clone: true
    ),
];
