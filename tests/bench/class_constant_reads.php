<?php
// iters: 200000
class ValueSource {
    public const NUMBER = 3;
    public const LABEL = 'red';
    public string $label = 'red';
    public array $items = [1, 2, 3];
    function run($mode, $n) {
        $sum = 0;
        $start = hrtime(true);
        switch ($mode) {
            case 'self':
                for ($i = 0; $i < $n; ++$i) $sum += self::NUMBER;
                break;
            case 'named':
                for ($i = 0; $i < $n; ++$i) $sum += ValueSource::NUMBER;
                break;
            case 'late':
                for ($i = 0; $i < $n; ++$i) $sum += static::NUMBER;
                break;
            case 'label':
                for ($i = 0; $i < $n; ++$i) {
                    if (self::LABEL === $this->label) $sum += 3;
                }
                break;
            case 'length':
                for ($i = 0; $i < $n; ++$i) $sum += strlen($this->label);
                break;
            case 'count':
                for ($i = 0; $i < $n; ++$i) $sum += count($this->items);
                break;
            default:
                throw new InvalidArgumentException($mode);
        }
        $elapsed = hrtime(true) - $start;
        if ($sum !== 3 * $n) throw new LogicException("Unexpected sum $sum");
        return $elapsed / $n;
    }
}
$source = new ValueSource;
$mode = $argv[1] ?? 'self';
$source->run($mode, 400);
echo $source->run($mode, 200000), "\n";
