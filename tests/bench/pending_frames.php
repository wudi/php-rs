<?php
// Keep the arithmetic identical when the last argument is a temporary
// (pending call) or a local (adjacent sends). Also exercise a nested call.
class Pricing {
    public function apply(int $price, int $fee = 2): int {
        return $price < 1000 ? $price + $fee : $price - 1;
    }

    public function run(int $n, bool $implicit): int {
        $total = 0;
        if ($implicit) {
            for ($i = 0; $i < $n; ++$i) $total += $this->apply($i % 2000);
        } else {
            $alias = $this;
            for ($i = 0; $i < $n; ++$i) $total += $alias->apply($i % 2000);
        }
        return $total;
    }
}

function applyFee(int $price, int $fee = 2): int {
    return $price < 1000 ? $price + $fee : $price - 1;
}

$pricing = new Pricing();
$fn = 'applyFee';
$n = 300000;
$total = 0;
$start = hrtime(true);
switch ($argv[1]) {
    case 'implicit':
    case 'alias':
        $total = $pricing->run($n, $argv[1] === 'implicit');
        break;
    case 'method':
        for ($i = 0; $i < $n; ++$i) $total += $pricing->apply($i % 2000);
        break;
    case 'function':
        for ($i = 0; $i < $n; ++$i) $total += applyFee($i % 2000);
        break;
    case 'nested':
        for ($i = 0; $i < $n; ++$i) $total += $pricing->apply(applyFee($i % 2000));
        break;
    case 'adjacent':
        for ($i = 0; $i < $n; ++$i) {
            $price = $i % 2000;
            $total += $pricing->apply($price);
        }
        break;
    case 'dynamic':
        for ($i = 0; $i < $n; ++$i) $total += $fn($i % 2000);
        break;
    default:
        throw new InvalidArgumentException($argv[1]);
}
$ns = (hrtime(true) - $start) / $n;
echo $total, ' ', $ns, "\n";
