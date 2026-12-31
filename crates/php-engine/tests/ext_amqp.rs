#![cfg(all(not(target_os = "wasi"), feature = "ext-amqp"))]

use php_engine::builtins::extensions::shared_registry;
use php_engine::{RequestGuard, Vm};

fn run_php(code: &str) -> String {
    let _request = RequestGuard::begin();
    let mut vm = Vm::with_extensions("cli", shared_registry()).unwrap();
    vm.capture_output();
    let src = code.trim_start().strip_prefix("<?php").unwrap_or(code);
    let status = vm.run_direct(src);
    let out = String::from_utf8_lossy(&vm.take_output()).into_owned();
    assert_eq!(status, 0, "PHP failed with status {status}:\n{out}");
    out
}

#[test]
fn amqp_constants_and_offline_classes() {
    let out = run_php(
        r#"<?php
        var_dump(extension_loaded('amqp'));
        var_dump(AMQP_EXTENSION_VERSION);
        var_dump(class_exists('AMQPConnection'), class_exists('AMQPQueue'));
        $d = new AMQPDecimal(3, 9);
        var_dump($d->getExponent(), $d->getSignificand());
        $t = new AMQPTimestamp(42);
        var_dump($t->getTimestamp());
        $p = new AMQPBasicProperties('text/plain');
        var_dump($p->getContentType());
        $c = new AMQPConnection(['host' => '127.0.0.1', 'port' => 5672]);
        var_dump($c->getHost(), $c->isConnected());
        "#,
    );
    assert!(out.contains("bool(true)"), "{out}");
    assert!(out.contains("string(5) \"2.3.0\""), "{out}");
    assert!(out.contains("int(3)"), "{out}");
    assert!(out.contains("string(9) \"127.0.0.1\""), "{out}");
    assert!(out.contains("bool(false)"), "{out}");
}

#[test]
fn amqp_rejects_invalid_verify_and_serialization() {
    let out = run_php(
        r#"<?php
        try { new AMQPConnection(['verify' => 'maybe']); echo "accepted\n"; }
        catch (AMQPConnectionException $e) { echo "rejected\n"; }
        try { serialize(new AMQPConnection()); echo "serialized\n"; }
        catch (Exception $e) { echo $e->getMessage(), "\n"; }
        "#,
    );
    assert!(out.contains("rejected"), "{out}");
    assert!(
        out.contains("Serialization of 'AMQPConnection' is not allowed"),
        "{out}"
    );
}

#[test]
fn amqp_live_broker_optional() {
    if std::env::var("PHP_RS_AMQP_LIVE").ok().as_deref() != Some("1") {
        return;
    }
    let out = run_php(
        r#"<?php
        $host = getenv('PHP_AMQP_HOST') ?: '127.0.0.1';
        $cnn = new AMQPConnection(['host' => $host, 'port' => 5672]);
        $cnn->connect();
        var_dump($cnn->isConnected());
        $ch = new AMQPChannel($cnn);
        $ex = new AMQPExchange($ch);
        $ex->setName('phprs.ext.amqp');
        $ex->setType(AMQP_EX_TYPE_FANOUT);
        $ex->declareExchange();
        $q = new AMQPQueue($ch);
        $q->setName('phprs.ext.amqp.q');
        $q->setFlags(AMQP_DURABLE);
        $q->declareQueue();
        $q->bind('phprs.ext.amqp', '');
        $ex->publish('hello');
        $msg = $q->get(AMQP_AUTOACK);
        var_dump($msg ? $msg->getBody() : null);
        $cnn->disconnect();
        "#,
    );
    assert!(out.contains("bool(true)"), "{out}");
    assert!(out.contains("hello"), "{out}");
}
