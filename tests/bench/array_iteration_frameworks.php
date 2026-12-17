<?php
// Supplemental framework inputs from the VM investigation. Keep the nine
// standard programs and their iteration counts independent of these controls.
use Illuminate\Support\Collection;
use Illuminate\Support\Str;

function framework_probe(string $case, int $size, int $rounds): array
{
    $corpora = getenv('PHPRS_CORPORA') ?: dirname(__DIR__, 2) . '/target/lsp-corpora';
    if ($case === 'has-filters') {
        require $corpora . '/wordpress/wp-includes/class-wp-hook.php';
        $hook = new WP_Hook();
        $hook->callbacks = array_fill(0, $size, ['trim' => ['function' => 'trim', 'accepted_args' => 1]]);
        $operation = fn() => (int) $hook->has_filters();
        $expected = 1;
    } else {
        require $corpora . '/laravel/vendor/autoload.php';
        if ($case === 'starts-with') {
            $needles = array_fill(0, $size, 'abc');
            $operation = fn() => (int) Str::startsWith('abcdef', $needles);
            $expected = 1;
        } elseif ($case === 'filter-sum' && $size >= 4) {
            $collection = Collection::make(range(1, $size));
            $operation = fn() => $collection->filter(fn($v) => $v !== 4)->sum();
            $expected = intdiv($size * ($size + 1), 2) - 4;
        } else {
            throw new InvalidArgumentException("invalid framework case or size");
        }
    }

    // Warm the autoloader and the unchanged inputs before the timed calls.
    if ($operation() !== $expected) throw new LogicException("warmup mismatch");
    $sum = 0;
    $start = hrtime(true);
    for ($round = 0; $round < $rounds; ++$round) {
        $sum += $operation();
    }
    $ns = hrtime(true) - $start;
    if ($sum !== $rounds * $expected) throw new LogicException("framework sum mismatch");
    return ['ns' => $ns, 'checksum' => $sum, 'state' => [$case, $size, $expected]];
}
