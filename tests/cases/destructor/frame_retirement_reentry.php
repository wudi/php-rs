<?php
function traceDepth(): string {
    return implode('>', array_column(debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS), 'function'));
}
class TraceDrop {
    public function __construct(private string $message) {}
    public function __destruct() {
        echo $this->message, ' ', traceDepth(), "\n";
    }
}
function usedReturn() {
    $local = new TraceDrop('local');
    return new TraceDrop('used');
}
function unusedReturn() {
    $local = new TraceDrop('local-unused');
    return new TraceDrop('unused');
}
function forwardingCall() {
    $result = usedReturn();
    unset($result);
    unusedReturn();
}
forwardingCall();

// A local destructor can throw after RETURN has filled the caller's
// temporary. The result must die in that caller before unwinding further.
class ThrowOnRelease {
    public function __destruct() { throw new Exception('local failed'); }
}
function interruptedReturn(): TraceDrop {
    $local = new ThrowOnRelease;
    return new TraceDrop('abandoned');
}
function relayInterrupted(): TraceDrop {
    $witness = new TraceDrop('relay');
    return interruptedReturn();
}
function catchInterrupted() {
    for ($i = 0; $i < 2; ++$i) {
        try {
            $value = relayInterrupted();
        } catch (Throwable $error) {
            echo $error->getMessage(), ' ', (int) isset($value), "\n";
        }
    }
    try {
        try {
            $value = interruptedReturn();
        } finally {
            echo "finally\n";
        }
    } catch (Throwable $error) {
        echo $error->getMessage(), "\n";
    }
}
catchInterrupted();

class ThrowOnResult {
    public function __destruct() { throw new Exception('result failed'); }
}
function interruptedTwice() {
    $local = new ThrowOnRelease;
    return new ThrowOnResult;
}
try {
    $value = interruptedTwice();
} catch (Throwable $error) {
    echo $error->getMessage(), ' ', $error->getPrevious()?->getMessage(), "\n";
}

// The interrupted result and a strict comparison release only the
// temporary handle. Neither should add the cycle back to the root buffer.
class CollectOnRelease {
    public function __destruct() {
        gc_collect_cycles();
        throw new Exception('collected');
    }
}
function interruptedCycle(&$weak) {
    $local = new CollectOnRelease;
    $value = new stdClass;
    $value->self = $value;
    $weak = WeakReference::create($value);
    return $value;
}
try {
    $value = interruptedCycle($weak);
} catch (Throwable $error) {
    var_dump($weak->get() !== null);
    gc_collect_cycles();
    var_dump(null === $weak->get());
    $remaining = $weak->get();
    unset($remaining->self);
}
