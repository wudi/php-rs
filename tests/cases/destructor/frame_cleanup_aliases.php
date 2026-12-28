<?php
class CleanupEntry {
    public function __construct(private string $name, private bool $fail = false) {}
    public function __destruct() {
        echo "drop ", $this->name, "\n";
        if ($this->fail) throw new RuntimeException($this->name);
    }
}

function cleanupFrame(string $prefix, bool $fail, &$saved): void {
    $bytes = $prefix . "\0\xff";
    $items = [new CleanupEntry("first", $fail), $bytes];
    $alias = $items;
    $ref =& $saved;
    $ref = $alias[1] . "é";
    $last = new CleanupEntry("last");
    if ($fail) return;
    $suffix = [$bytes, $alias, $items];
    echo bin2hex($suffix[1][1]), "\n";
}

foreach ([false, true, false] as $fail) {
    try {
        cleanupFrame(str_repeat("λ", 3), $fail, $saved);
    } catch (RuntimeException $error) {
        echo "caught ", $error->getMessage(), "\n";
    }
    echo bin2hex($saved), "\n";
}
