<?php
$corpora = getenv('PHPRS_CORPORA') ?: dirname(__DIR__, 3) . '/target/lsp-corpora';
require $corpora . '/composer-demo/vendor/autoload.php';
use League\CommonMark\CommonMarkConverter;

$md = <<<'MD'
# Release Notes v8.5

Welcome to **php-rs**, a *pure-Rust* PHP 8.5 runtime with [Cranelift JIT](https://cranelift.dev).

## Key Highlights

- **Byte-identical** output with `php -n` across 1,065 differential tests
- Native multi-worker HTTP/1.1 Keep-Alive server (`php-rs serve`)
- Super Preload + `.phprs-idx` binary autoloading

```php
function fib(int $n): int {
    return $n <= 1 ? $n : fib($n - 1) + fib($n - 2);
}
```

> Note: Always verify against the pinned reference binary before merging.

1. First item with `inline_code()` and **bold text**
2. Second item with *emphasis* and a [link](https://example.com/docs)
3. Third item with numbers: 100, 200, 300.
MD;

$converter = new CommonMarkConverter(['html_input' => 'strip', 'allow_unsafe_links' => false]);
$iterations = max(1, (int)($argv[1] ?? 100));
require dirname(__DIR__) . '/framework_pass.php';
do {
    $t0 = hrtime(true);
    $bytes = 0;
    $last_hash = '';
    for ($i = 0; $i < $iterations; $i++) {
        $html = (string)$converter->convert($md);
        $bytes += strlen($html);
        if ($i === $iterations - 1) $last_hash = substr(sha1($html), 0, 12);
    }
    $ms = (hrtime(true) - $t0) / 1e6;
} while (finishFrameworkPass($ms, "$bytes:$last_hash"));
