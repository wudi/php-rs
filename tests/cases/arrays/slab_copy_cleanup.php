<?php
// The literal and the static must start fresh on each cached request.
function copy_buckets(string $prefix): array {
    static $calls = 0;
    $literal = ['seed' => ["a\0b"], 'keep' => ['é']];
    $copy = $literal;
    $copy['seed'][0] .= $prefix;
    unset($copy['keep']);
    $copy["k\0" . $prefix] = [++$calls];
    $copy['keep'] = array_fill(3, 2, $literal['seed']);
    $copy['keep'][3][] = $prefix;
    $copy['keep'][] = 'tail';
    return [$literal, $copy];
}

foreach (["\xff", '漢'] as $prefix) {
    echo bin2hex(serialize(copy_buckets($prefix))), "\n";
}

class BucketCleanup {
    public function __construct(private string $name) {}
    public function __destruct() {
        echo $this->name, "\n";
        if ($this->name === 'throw') {
            throw new Exception('cleanup');
        }
    }
}

function retire_buckets(): void {
    $child = [new BucketCleanup('shared')];
    $items = ['left' => $child, 'right' => $child,
              'nested' => [[new BucketCleanup('throw')]],
              'last' => [new BucketCleanup('suffix')]];
    unset($child, $items);
}

try {
    retire_buckets();
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
