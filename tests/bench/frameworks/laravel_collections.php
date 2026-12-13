<?php
$corpora = getenv('PHPRS_CORPORA') ?: dirname(__DIR__, 3) . '/target/lsp-corpora';
spl_autoload_register(function (string $class) use ($corpora) {
    $prefix = 'Illuminate\\';
    if (!str_starts_with($class, $prefix)) return;
    $rel = str_replace('\\', '/', substr($class, strlen($prefix)));
    $candidates = [
        $corpora . '/laravel/src' . '/Illuminate/' . $rel . '.php',
        $corpora . '/laravel/src' . '/Illuminate/Collections/' . basename($rel) . '.php',
        $corpora . '/laravel/src' . '/Illuminate/Collections/Traits/' . basename($rel) . '.php',
        $corpora . '/laravel/src' . '/Illuminate/Conditionable/Traits/' . basename($rel) . '.php',
        $corpora . '/laravel/src' . '/Illuminate/Macroable/Traits/' . basename($rel) . '.php',
    ];
    foreach ($candidates as $file) {
        if (is_file($file)) { require $file; return; }
    }
});
require $corpora . '/laravel/src' . '/Illuminate/Collections/helpers.php';

use Illuminate\Support\Collection;
use Illuminate\Support\Arr;

$orders = [];
for ($i = 1; $i <= 200; $i++) {
    $orders[] = [
        'id' => $i,
        'tier' => ($i % 3 === 0) ? 'gold' : (($i % 2 === 0) ? 'silver' : 'bronze'),
        'amount' => ($i % 100) * 1.5,
        'active' => ($i % 5) !== 0,
    ];
}

$iterations = max(1, (int)($argv[1] ?? 100));
require dirname(__DIR__) . '/framework_pass.php';
do {
    $t0 = hrtime(true);
    $sum = 0.0;
    for ($iter = 0; $iter < $iterations; $iter++) {
        $res = Collection::make($orders)
            ->filter(fn($o) => $o['active'] && $o['amount'] >= 15.0)
            ->groupBy('tier')
            ->map(fn($grp) => $grp->sum('amount'))
            ->all();
        $sum += ($res['gold'] ?? 0) + ($res['silver'] ?? 0) + ($res['bronze'] ?? 0);
    }
    $ms = (hrtime(true) - $t0) / 1e6;
} while (finishFrameworkPass($ms, round($sum, 2)));
