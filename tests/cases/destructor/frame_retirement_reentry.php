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
