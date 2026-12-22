<?php
use GuzzleHttp\Psr7\Request;
use GuzzleHttp\Psr7\Uri;

$corpora = getenv('PHPRS_CORPORA') ?: dirname(__DIR__, 3) . '/target/lsp-corpora';
require $corpora . '/composer-demo/vendor/autoload.php';
require dirname(__DIR__) . '/framework_pass.php';

$template = new Request('GET', 'https://catalog.example/products?limit=25&page=1', [
    'Accept' => 'application/json',
    'Accept-Language' => 'en',
]);
$iterations = max(1, (int)($argv[1] ?? 1500));
do {
    $targets = $headers = [];
    $t0 = hrtime(true);
    for ($i = 0; $i < $iterations; $i++) {
        $uri = Uri::withQueryValues($template->getUri(), [
            'page' => (string) (1 + $i % 100),
            'category' => $i % 2 ? 'tea & coffee' : 'fruit',
        ]);
        $request = $template->withUri($uri)
            ->withHeader('X-Request-Id', (string) $i)
            ->withAddedHeader('accept-language', 'fr;q=0.8');
        $targets[] = $request->getRequestTarget();
        $headers[] = $request->getHeaderLine('Accept-Language') . ':' . $request->getHeaderLine('x-request-id');
    }
    $ms = (hrtime(true) - $t0) / 1e6;
} while (finishFrameworkPass($ms, [crc32(implode("\n", $targets)), crc32(implode("\n", $headers)), $template->getRequestTarget(), $template->getHeaders()]));
