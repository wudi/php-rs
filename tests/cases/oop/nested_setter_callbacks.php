<?php
class Sink {
    public array $values = [];
    public string $item {
        set {
            if ($value === 'stop') {
                throw new RuntimeException($value);
            }
            $this->values[] = $value;
        }
    }

    public function collect(string $value): bool {
        $this->item = $value;
        return func_get_arg(1) !== 'skip';
    }

    public function run(array $items): array {
        return array_filter($items, [$this, 'collect'], ARRAY_FILTER_USE_BOTH);
    }
}

$sink = new Sink;
for ($i = 0; $i < 120; ++$i) {
    $sink->run(['a' => 'warm']);
    $sink->values = [];
}
try {
    $sink->run(['first' => 'before', 'second' => 'stop', 'last' => 'unreached']);
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
    foreach ($e->getTrace() as $frame) {
        echo $frame['function'], "\n";
    }
}
var_dump($sink->run(['skip' => 'after', 'keep' => 'done']), $sink->values);
try {
    $sink->item = [];
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
