<?php
$corpora = getenv('PHPRS_CORPORA') ?: dirname(__DIR__, 3) . '/target/lsp-corpora';
require $corpora . '/composer-demo/vendor/autoload.php';
use Symfony\Component\Yaml\Yaml;

$yaml = <<<'YAML'
framework:
    secret: '%env(APP_SECRET)%'
    http_method_override: false
    handle_all_throwables: true
    php_errors:
        log: true
    router:
        utf8: true
        strict_requirements: null
    cache:
        app: cache.adapter.filesystem
        pools:
            doctrine.result_cache_pool:
                adapter: cache.app
            doctrine.system_cache_pool:
                adapter: cache.system
services:
    _defaults:
        autowire: true
        autoconfigure: true
    App\Controller\:
        resource: '../src/Controller/'
        tags: ['controller.service_arguments']
    App\Service\OrderPricer:
        arguments:
            $taxRate: 0.0825
            $discounts: [5, 10, 15, 25]
            $regions: { us: 'us-east-1', eu: 'eu-west-1', ap: 'ap-northeast-1' }
YAML;

$iterations = max(1, (int)($argv[1] ?? 400));
require dirname(__DIR__) . '/framework_pass.php';
do {
    $t0 = hrtime(true);
    $acc = 0;
    for ($i = 0; $i < $iterations; $i++) {
        $parsed = Yaml::parse($yaml);
        $dumped = Yaml::dump($parsed, 4);
        $acc += strlen($dumped) + count($parsed['services']);
    }
    $ms = (hrtime(true) - $t0) / 1e6;
} while (finishFrameworkPass($ms, $acc));
