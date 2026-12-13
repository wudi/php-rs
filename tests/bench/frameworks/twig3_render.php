<?php
$corpora = getenv('PHPRS_CORPORA') ?: dirname(__DIR__, 3) . '/target/lsp-corpora';
require $corpora . '/composer-demo/vendor/autoload.php';
use Twig\Environment;
use Twig\Loader\ArrayLoader;

$loader = new ArrayLoader([
    'base.html.twig' => '<!doctype html><html><head><title>{{ title }}</title></head><body>{% block body %}{% endblock %}</body></html>',
    'orders.html.twig' => '{% extends "base.html.twig" %}{% block body %}<h1>{{ heading }} ({{ items|length }})</h1><ul>{% for item in items %}<li class="{{ loop.index is odd ? "odd" : "even" }}">{{ item.name|upper }}: ${{ item.price|number_format(2) }} {% if item.vip %}[VIP]{% endif %}</li>{% endfor %}</ul>{% endblock %}',
]);
$twig = new Environment($loader, ['cache' => false, 'auto_reload' => false]);
$items = [];
for ($k = 1; $k <= 30; $k++) {
    $items[] = ['name' => "Product #$k", 'price' => $k * 3.75, 'vip' => ($k % 3) === 0];
}
// Compile template once, then measure steady-state renders.
$tpl = $twig->load('orders.html.twig');
$iterations = max(1, (int)($argv[1] ?? 500));
require dirname(__DIR__) . '/framework_pass.php';
do {
    $t0 = hrtime(true);
    $bytes = 0;
    $last_hash = '';
    for ($i = 0; $i < $iterations; $i++) {
        $html = $tpl->render(['title' => "Report #$i", 'heading' => "Orders Batch $i", 'items' => $items]);
        $bytes += strlen($html);
        if ($i === $iterations - 1) $last_hash = substr(sha1($html), 0, 12);
    }
    $ms = (hrtime(true) - $t0) / 1e6;
} while (finishFrameworkPass($ms, "$bytes:$last_hash"));
