<?php
$corpora = getenv('PHPRS_CORPORA') ?: dirname(__DIR__, 3) . '/target/lsp-corpora';
require $corpora . '/composer-demo/vendor/autoload.php';
use Symfony\Component\ExpressionLanguage\ExpressionLanguage;
use Symfony\Component\String\ByteString;
use Symfony\Component\String\UnicodeString;

$expr = new ExpressionLanguage();
$iterations = max(1, (int)($argv[1] ?? 400));
require dirname(__DIR__) . '/framework_pass.php';
do {
    $t0 = hrtime(true);
    $acc = 0;
    for ($i = 0; $i < $iterations; $i++) {
        $ok = $expr->evaluate('user.age >= 18 and (user.tier == "gold" or order.total > 100)', [
            'user' => (object)['age' => 15 + ($i % 15), 'tier' => ($i % 2 === 0) ? 'gold' : 'silver'],
            'order' => (object)['total' => 50 + ($i % 120)],
        ]);
        $s = (new ByteString("  Order_Item_{$i}_Summary  "))->trim()->snake()->upper();
        $u = (new UnicodeString("héllo wörld #$i"))->ascii()->title(true);
        $acc += ($ok ? 1 : 0) + $s->length() + $u->length();
    }
    $ms = (hrtime(true) - $t0) / 1e6;
} while (finishFrameworkPass($ms, $acc));
