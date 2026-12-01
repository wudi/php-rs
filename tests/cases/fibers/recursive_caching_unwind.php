<?php
class SuspendingChildren extends RecursiveArrayIterator {
    public function getChildren(): ?RecursiveArrayIterator {
        try {
            Fiber::suspend();
        } finally {
            echo "cache finally\n";
        }
    }
}

$fiber = new Fiber(function () {
    $it = new RecursiveCachingIterator(
        new SuspendingChildren([[1], [2]]),
        CachingIterator::CATCH_GET_CHILD
    );
    foreach ($it as $_) {}
    echo "unreachable\n";
});
$fiber->start();
unset($fiber);
echo "cache done\n";

class ThrowingChildren extends RecursiveArrayIterator {
    public function getChildren(): ?RecursiveArrayIterator {
        echo "ordinary exception\n";
        throw new RuntimeException('expected');
    }
}
$input = new ThrowingChildren([[1], [2]]);
foreach (new RecursiveIteratorIterator($input, RecursiveIteratorIterator::LEAVES_ONLY, RecursiveIteratorIterator::CATCH_GET_CHILD) as $_) {}
$input = new ThrowingChildren([[1], [2]]);
foreach (new RecursiveCachingIterator($input, CachingIterator::CATCH_GET_CHILD) as $_) {}
echo "continued\n";
