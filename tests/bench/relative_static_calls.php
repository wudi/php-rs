<?php
// Same arithmetic through private, late-bound and named method calls.
class StaticPrice {
    private static function computeFee(int $price): int {
        return $price < 1000 ? $price + 2 : $price - 1;
    }

    public static function fee(int $price): int {
        return $price < 1000 ? $price + 2 : $price - 1;
    }

    public function run(string $mode, int $n): int {
        $sum = 0;
        switch ($mode) {
            case 'self':
                for ($i = 0; $i < $n; ++$i) $sum += self::computeFee($i);
                break;
            case 'late':
                for ($i = 0; $i < $n; ++$i) $sum += static::fee($i);
                break;
            case 'pending':
                for ($i = 0; $i < $n; ++$i) $sum += self::computeFee($i % 2000);
                break;
            case 'named':
                for ($i = 0; $i < $n; ++$i) $sum += StaticPrice::fee($i);
                break;
        }
        return $sum;
    }
}
class SpecialPrice extends StaticPrice {
    public static function fee(int $price): int { return $price + 3; }
}

$mode = $argv[1];
$obj = $mode === 'inherited' ? new SpecialPrice : new StaticPrice;
if ($mode === 'inherited') $mode = 'late';
$n = 200000;
for ($i = 0; $i < 40; ++$i) $obj->run($mode, 10);
$start = hrtime(true);
$sum = $obj->run($mode, $n);
echo $sum, ' ', (hrtime(true) - $start) / $n, "\n";
