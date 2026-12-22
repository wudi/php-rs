<?php
use Symfony\Component\Cache\Adapter\ArrayAdapter;
use Symfony\Contracts\Cache\ItemInterface;

$corpora = getenv('PHPRS_CORPORA') ?: dirname(__DIR__, 3) . '/target/lsp-corpora';
require $corpora . '/composer-demo/vendor/autoload.php';
require dirname(__DIR__) . '/framework_pass.php';

$iterations = max(1, (int)($argv[1] ?? 10000));
do {
    $cache = new ArrayAdapter(0, false, 0, 128);
    $total = $loads = 0;
    $loadPrice = static function (ItemInterface $item) use (&$loads): int {
        ++$loads;
        return 100 + (int) substr($item->getKey(), 4) * 17;
    };
    $t0 = hrtime(true);
    for ($i = 0; $i < $iterations; $i++) {
        // Frequently viewed products share the cache with a rotating catalog.
        $id = $i % 5 ? $i % 64 : 64 + $i % 1024;
        $total += $cache->get('sku.' . $id, $loadPrice);
    }
    $ms = (hrtime(true) - $t0) / 1e6;
} while (finishFrameworkPass($ms, [$total, $loads]));
