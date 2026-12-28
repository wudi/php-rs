<?php
class FrameMarker {
    public function __construct(public string $name) {}
    public function __destruct() {
        if ($this->name !== '') echo "drop ", $this->name, "\n";
    }
}

function growRows(array $seed, FrameMarker $marker, int $width, bool $fail): array {
    $alias = $marker;
    $packed = $seed;
    $map = ['first' => $seed];
    for ($i = 0; $i < $width; ++$i) {
        $packed[] = $i;
        $map["k$i"] = $packed[$i];
    }
    $copy = $map;
    $copy['first'][] = $width;
    if ($fail) throw new DomainException("width $width");
    return [count($packed), count($map), count($copy['first']), count($seed)];
}

function collectRows($row, $suffix) {
    return implode(',', $row) . $suffix;
}

function batch(string $label, int $width, bool $fail): string {
    // The outer call stays pending until the nested call returns or throws.
    return collectRows(growRows([1, 2], new FrameMarker($label), $width, $fail), '!');
}

ini_set('memory_limit', '64M');
for ($i = 0; $i < 100; ++$i) batch('', $i % 17, false);
foreach ([0, 7, 16, 65, 130, 1025] as $width) {
    try {
        echo batch("a$width", $width, $width === 65), "\n";
    } catch (DomainException $e) {
        echo $e->getMessage(), "\n";
    }
}

foreach ([1, 2] as $pass) {
    memory_reset_peak_usage();
    $before = memory_get_usage();
    $result = batch('', 4096, false);
    $peak = memory_get_peak_usage();
    var_dump($result, $peak > $before, $peak > memory_get_usage());
}
