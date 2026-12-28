<?php
class FrameMarker {
    public function __construct(private string $name, private bool $fail = false) {}
    public function __destruct() {
        echo "drop ", $this->name, "\n";
        if ($this->fail) throw new RuntimeException($this->name);
    }
}

function separateRows(string $seed, bool $fail, &$saved): void {
    static $calls = 0;
    $key = $seed . "\0";
    $text = $key;
    $packed = [null, $text, 42, $text];
    unset($packed[2]);
    $map = [$key => $packed, 'alias' => $packed, 'removed' => 1];
    for ($i = 0; $i < 36; ++$i) $map["name$i"] = $i;
    unset($map['removed'], $map['name2'], $map['name8']);
    $copy = $map;
    $copy['name2'] = ++$calls;
    $copy[$key][1] .= $text;
    $copy[$key][4096] = $text . "\xff";
    $text .= $text;
    $text .= "!";
    $saved = [$copy['name2'], $map[$key], $copy['alias'], $copy[$key], $text];
    echo count($map), ' ', count($copy), ' ', array_key_last($copy), "\n";
    $children = [new FrameMarker("child", $fail), $copy];
    $parents = ['left' => $children, 'right' => $children];
    $tail = new FrameMarker("tail");
}

foreach ([false, true, false] as $fail) {
    try {
        separateRows(str_repeat("a", 3), $fail, $saved);
    } catch (RuntimeException $e) {
        echo "caught ", $e->getMessage(), "\n";
    }
    echo $saved[0], ' ', implode(',', array_keys($saved[1])), ' ',
         (int) ($saved[1] === $saved[2]), ' ', bin2hex($saved[3][1]), ' ',
         bin2hex($saved[3][4096]), ' ', bin2hex($saved[4]), "\n";
}
