<?php
// An implicit "fall off the end" return violates every non-void return type,
// nullable and mixed included; the error names the closing brace's line.
function f(): mixed {}
function g(): ?iterable {}
function h(): ?int {
    if (false) {
        return 1;
    }
}
foreach (['f', 'g', 'h'] as $fn) {
    try {
        $fn();
    } catch (TypeError $e) {
        echo get_class($e), ': ', $e->getMessage(), "\n";
    }
}

class C
{
    public function m(): int
    {
    }
}
try {
    (new C)->m();
} catch (TypeError $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}

$cl = function (): string {
};
try {
    $cl();
} catch (TypeError $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}

// mixed still accepts an explicit `return;`... as a compile error with the hint
function k(): mixed { return; }
