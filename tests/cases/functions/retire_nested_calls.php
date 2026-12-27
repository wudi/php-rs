<?php
// Keep a temporary object and an alias live in each unfinished call during unwind.
class PendingArgument {
    public static array $released = [];
    public function __construct(private int $level) {}
    public function __destruct() {
        self::$released[] = $this->level;
    }
}
function finishLevel(PendingArgument $arg, int &$counter, int $child): int {
    ++$counter;
    return 1 + $child;
}
function descend(int $level, int &$counter, bool $fail): int {
    if ($level === 0) {
        if ($fail) throw new Exception('stop');
        return 0;
    }
    return finishLevel(new PendingArgument($level), $counter,
        descend($level - 1, $counter, $fail));
}
foreach ([false, true, false] as $fail) {
    PendingArgument::$released = [];
    $counter = 0;
    try {
        echo descend(40, $counter, $fail), "\n";
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
    echo $counter, ' ', implode(',', PendingArgument::$released), "\n";
}
