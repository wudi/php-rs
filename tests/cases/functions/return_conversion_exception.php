<?php
function receiveInt(int $n): int { return $n; }
function returnInt($n): int { return $n; }
function returnText($n): string { return $n; }
class FailedCast {
    public function __toString(): string {
        throw new RuntimeException('cast');
    }
}
function showChain(Throwable $t) {
    do {
        echo get_class($t), ' ', $t->getMessage(), ' at ', $t->getLine(), "\n";
    } while ($t = $t->getPrevious());
}
set_error_handler(function ($level) {
    echo $level, ' ', debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS, 2)[1]['function'], "\n";
    throw new RuntimeException('conversion');
});
foreach (['7', '3.5', 2.5, '42', '3.5'] as $n) {
    try { var_dump(receiveInt($n)); } catch (Throwable $t) { showChain($t); }
    try { var_dump(returnInt($n)); } catch (Throwable $t) { showChain($t); }
}
restore_error_handler();
foreach (['ok', new FailedCast, 'again', new FailedCast] as $x) {
    try { var_dump(returnText($x)); } catch (Throwable $t) { showChain($t); }
}
