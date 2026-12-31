<?php
// Hot-path timings for AMQP value objects and offline connection setup.

function bench(string $label, callable $fn): void
{
    $start = hrtime(true);
    $fn();
    $ms = (hrtime(true) - $start) / 1e6;
    printf("%s %.3f ms\n", $label, $ms);
}

bench("AMQPDecimal construct 50k", function () {
    for ($i = 0; $i < 50000; $i++) {
        $d = new AMQPDecimal(2, $i & 0xffff);
        $d->getSignificand();
    }
});

bench("AMQPBasicProperties 20k", function () {
    for ($i = 0; $i < 20000; $i++) {
        $p = new AMQPBasicProperties("text/plain", null, ["n" => $i], 2, 0);
        $p->getHeaders();
    }
});

bench("AMQPConnection construct 10k", function () {
    for ($i = 0; $i < 10000; $i++) {
        $c = new AMQPConnection(["host" => "127.0.0.1", "port" => 5672]);
        $c->getHost();
    }
});

if ($host = getenv('PHP_AMQP_HOST')) {
    $c = new AMQPConnection(['host' => $host]);
    $c->connect();
    $ch = new AMQPChannel($c);
    $q = new AMQPQueue($ch);
    $q->setName('bench.' . getmypid());
    $q->setFlags(AMQP_EXCLUSIVE);
    $q->declareQueue();
    $name = $q->getName();
    $ex = new AMQPExchange($ch);
    $body = str_repeat('x', 256);
    $attrs = ['content_type' => 'text/plain', 'headers' => ['a' => 1, 'b' => 'two']];
    bench("publish 10k", function () use ($ex, $body, $name, $attrs, $q) {
        for ($i = 0; $i < 10000; $i++) {
            $ex->publish($body, $name, AMQP_NOPARAM, $attrs);
        }
        $q->declareQueue();
    });
    bench("get 5k", function () use ($q) {
        for ($i = 0; $i < 5000; $i++) {
            $q->get(AMQP_AUTOACK);
        }
    });
    bench("consume 5k", function () use ($q) {
        $n = 0;
        $q->consume(function () use (&$n) {
            return ++$n < 5000;
        }, AMQP_AUTOACK);
    });
    $c->disconnect();
}
