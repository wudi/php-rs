<?php
declare(strict_types=1);

final class Marker {
    public function __construct(private string $name) {}
    public function __destruct() { echo "drop $this->name\n"; }
}

function retireMap(): void {
    $item = new Marker('shared');
    $weak = WeakReference::create($item);
    $map = [
        str_repeat('k', 12) => $item,
        'first' => new Marker('first'),
        'gap' => null,
        'again' => $item,
        'last' => new Marker('last'),
    ];
    unset($item, $map['gap']);
    $copy = $map;
    $copy['first'] = null;
    unset($copy);
    var_dump($weak->get() !== null);
    unset($map);
    var_dump($weak->get());
}
retireMap();

function compactKeys(string $base): array {
    $map = [];
    for ($i = 0; $i < 8; ++$i) {
        $key = $base . $i;
        $map[$key] = $key;
    }
    unset($map[$base . 2], $map[$base . 5]);
    $before = $map;
    $key = $base . 9;
    $map[$key] = $key;
    $key .= "!";
    $map[$key] = $key;
    $map[$base . 3] .= $base;
    return [array_keys($before), $map, array_key_exists($base . 9, $map)];
}
for ($i = 0; $i < 150; ++$i) {
    $out = compactKeys("key\0");
}
var_dump($out);
