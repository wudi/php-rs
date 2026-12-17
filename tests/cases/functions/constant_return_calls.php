<?php
function constantResult() { return 'result'; }
function defaultedResult($value = 7) { return 3; }
function widenedResult(): float { return 1; }
function &byRefResult() { return 2; }

class ConstantResultObject {
    public function result() { return 'base'; }

    public function __destruct() {
        echo 'drop ', implode('>', array_column(debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS), 'function')), "\n";
    }
}

class OverrideResultObject extends ConstantResultObject {
    public function result() { return 'override'; }
}

function temporaryReceiver() {
    return (new ConstantResultObject)->result();
}

$base = new ConstantResultObject;
$override = new OverrideResultObject;
foreach ([$base, $base, $override, $base, $override] as $receiver) {
    var_dump($receiver->result(), constantResult());
}
constantResult();
var_dump(temporaryReceiver());
var_dump(defaultedResult(), defaultedResult(new ConstantResultObject), widenedResult());
$callable = constantResult(...);
var_dump($callable(), $callable());

set_error_handler(static function ($level, $message) {
    echo $message, "\n";
    return true;
});
$reference =& byRefResult();
var_dump($reference);
restore_error_handler();

class BoundConstant {
    public function __construct(private int $id) {}
    public function value() { return 'value'; }
    public function callback() { return fn() => 7; }
    public function __destruct() {
        echo "drop $this->id\n";
        if ($this->id === 2) throw new Exception('stop');
    }
}

function callLiteral($call) {
    for ($i = 0; $i < 3; ++$i) {
        var_dump($call());
        $call();
    }
}

callLiteral(static fn() => false);
callLiteral('constantResult');
callLiteral((new BoundConstant(0))->callback());
for ($i = 1; $i <= 3; ++$i) {
    try {
        var_dump((new BoundConstant($i))->value());
        (new BoundConstant($i + 3))->value();
        var_dump(((new BoundConstant($i + 6))->callback())());
    } catch (Exception $e) {
        echo "caught ", $e->getMessage(), "\n";
    }
}
