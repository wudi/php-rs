<?php
use Symfony\Component\EventDispatcher\EventDispatcher;
use Symfony\Contracts\EventDispatcher\Event;

$corpora = getenv('PHPRS_CORPORA') ?: dirname(__DIR__, 3) . '/target/lsp-corpora';
require $corpora . '/composer-demo/vendor/autoload.php';
require dirname(__DIR__) . '/framework_pass.php';

final class CheckoutEvent extends Event {
    public function __construct(public int $subtotal, public bool $inStock) {}
}

$dispatcher = new EventDispatcher();
$dispatcher->addListener(CheckoutEvent::class, static function (CheckoutEvent $order) {
    if ($order->subtotal < 5000) {
        $order->subtotal += 495;
    }
}, -10);
$dispatcher->addListener(CheckoutEvent::class, static function (CheckoutEvent $order) {
    if (!$order->inStock) {
        $order->stopPropagation();
    }
}, 20);
$dispatcher->addListener(CheckoutEvent::class, static function (CheckoutEvent $order) {
    if ($order->subtotal >= 5000) {
        $order->subtotal -= 500;
    }
});

$iterations = max(1, (int)($argv[1] ?? 20000));
do {
    $t0 = hrtime(true);
    $total = $rejected = 0;
    for ($i = 0; $i < $iterations; $i++) {
        $order = $dispatcher->dispatch(new CheckoutEvent(1000 + $i % 9000, $i % 7 !== 0));
        if ($order->isPropagationStopped()) {
            $rejected += $order->subtotal;
        } else {
            $total += $order->subtotal;
        }
    }
    $ms = (hrtime(true) - $t0) / 1e6;
} while (finishFrameworkPass($ms, [$total, $rejected]));
