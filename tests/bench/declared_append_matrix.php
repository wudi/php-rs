<?php
// VM investigation, "Group insertion and array appends". All result checks
// run after the timed loop. Each round constructs a fresh destination.
use Illuminate\Support\Collection;

final class AppendDestination
{
    public array $items = [];

    public function fill(array $values): void
    {
        foreach ($values as $value) {
            $this->items[] = $value;
        }
    }
}

function groupedOrders(int $rounds): array
{
    $orders = $expected = [];
    for ($i = 1; $i <= 200; ++$i) {
        $row = [
            'id' => $i,
            'tier' => $i % 3 === 0 ? 'gold' : ($i % 2 === 0 ? 'silver' : 'bronze'),
            'amount' => ($i % 100) * 1.5,
            'active' => $i % 5 !== 0,
        ];
        if ($row['active'] && $row['amount'] >= 15.0) {
            $orders[$i - 1] = $row;
            $expected[$row['tier']][] = $row;
        }
    }
    if (count($orders) !== 144) throw new LogicException('unexpected row count');
    Collection::make($orders)->groupBy('tier');
    $start = hrtime(true);
    for ($i = 0; $i < $rounds; ++$i) {
        $result = Collection::make($orders)->groupBy('tier');
    }
    $ns = hrtime(true) - $start;
    $groups = [];
    foreach ($result as $tier => $group) $groups[$tier] = $group->all();
    return [$ns, $groups, $expected];
}

function appendValues(string $case, int $size, int $rounds): array
{
    $values = range(1, $size);
    $start = hrtime(true);
    for ($i = 0; $i < $rounds; ++$i) {
        switch ($case) {
            case 'traverse':
                foreach ($values as $value) {}
                break;
            case 'local':
                $result = [];
                foreach ($values as $value) $result[] = $value;
                break;
            case 'nested':
                $result = [[]];
                foreach ($values as $value) $result[0][] = $value;
                break;
            case 'declared':
                $result = new AppendDestination();
                foreach ($values as $value) $result->items[] = $value;
                break;
            case 'implicit':
                $result = new AppendDestination();
                $result->fill($values);
                break;
            case 'collection':
                $result = new Collection();
                foreach ($values as $value) $result->offsetSet(null, $value);
                break;
            default:
                throw new InvalidArgumentException($case);
        }
    }
    $ns = hrtime(true) - $start;
    $actual = match ($case) {
        'traverse' => $value,
        'local' => $result,
        'nested' => $result[0],
        'declared', 'implicit' => $result->items,
        'collection' => $result->all(),
    };
    return [$ns, $actual, $case === 'traverse' ? $size : $values];
}

[, $case, $size, $rounds] = $argv;
if ($size < 1 || $rounds < 1) throw new InvalidArgumentException('positive sizes required');
if ($case === 'collection' || $case === 'group') {
    $root = getenv('PHPRS_CORPORA') ?: dirname(__DIR__, 2) . '/target/lsp-corpora';
    require $root . '/laravel/vendor/autoload.php';
    Collection::make();
}
[$ns, $actual, $expected] = $case === 'group'
    ? groupedOrders((int) $rounds)
    : appendValues($case, (int) $size, (int) $rounds);
if ($actual !== $expected || serialize($actual) !== serialize($expected)) {
    throw new LogicException("incorrect output for $case");
}
echo json_encode(['ms' => $ns / 1e6, 'check' => hash('sha256', serialize($actual))], JSON_THROW_ON_ERROR), "\n";
