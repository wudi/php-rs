<?php
$corpora = getenv('PHPRS_CORPORA') ?: dirname(__DIR__, 3) . '/target/lsp-corpora';
require $corpora . '/composer-demo/vendor/autoload.php';
$parser = (new PhpParser\ParserFactory())->createForNewestSupportedVersion();
$printer = new PhpParser\PrettyPrinter\Standard();
$files = [
    $corpora . '/composer-demo/vendor/symfony/routing/Matcher/UrlMatcher.php',
    $corpora . '/composer-demo/vendor/symfony/yaml/Parser.php',
];
$iterations = max(1, (int)($argv[1] ?? 2));
require dirname(__DIR__) . '/framework_pass.php';
do {
    $t0 = hrtime(true);
    $nodes = 0;
    $bytes = 0;
    for ($i = 0; $i < $iterations; $i++) {
        foreach ($files as $f) {
            $ast = $parser->parse(file_get_contents($f));
            $nodes += count($ast);
            $bytes += strlen($printer->prettyPrint($ast));
        }
    }
    $ms = (hrtime(true) - $t0) / 1e6;
} while (finishFrameworkPass($ms, "$nodes:$bytes"));
