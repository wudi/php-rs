<?php
declare(strict_types=1);

class RecordBase {
    private int $number;
    public static int $released = 0;

    function __construct(array $fields, int $offset = 2) {
        if ($fields['id'] < 0) throw new DomainException('constructor');
        $this->number = $fields['id'] + $offset;
    }

    function next() {
        static $calls = 0;
        return [++$calls, $this->number, static::class, func_num_args()];
    }

    function read(array $fields, string $label = 'default') {
        static $reads = 0;
        ++$reads;
        if ($fields['fail']) throw new DomainException('read');
        return [$this->number, $fields['data'], $label, func_num_args(), $reads];
    }

    function join($a, $b, $c, $d = 9) {
        static $joins = 0;
        return [++$joins, $a, $b, $c, $d, func_num_args()];
    }

    function __destruct() { ++self::$released; }
}
class RecordChild extends RecordBase {}

function assemble($n, $hook) {
    $record = new RecordChild(['id' => $n, 'hook' => $hook]);
    $info = $record->next();
    $row = $record->read(['data' => $hook($n), 'fail' => $n === 181]);
    // Reuse the same source across one- and two-argument calls.
    $fields = ['data' => $info, 'fail' => false];
    $record->read($fields);
    $record->read($fields, 'unused');
    // Pass a temporary string and omit the fourth argument.
    return $record->join($info, $row, "item$n");
}

// Fail before and after entering read(), then reenter with its call pending.
$hook = static function ($n) {
    if ($n === 180) throw new DomainException('argument');
    if ($n === 182) return assemble(1, static fn($i) => $i);
    return $n + 1;
};
for ($i = 0; $i < 180; ++$i) $last = assemble($i, $hook);
var_dump($last, RecordBase::$released);
foreach ([-1, 180, 181, 182, 183] as $i) {
    try {
        var_dump(assemble($i, $hook));
    } catch (DomainException $e) {
        echo $e->getMessage(), ' ', $e->getTrace()[1]['function'], "\n";
    }
    var_dump(RecordBase::$released);
}

// A suspended pending call owns its reference until the last argument
// finishes. Activations run in the meantime can reuse other call buffers.
function accumulate(&$total, $delta) { $total += $delta; }
function update(&$total, $produce) { accumulate($total, $produce()); }
$total = 0;
$one = static fn() => 1;
for ($i = 0; $i < 180; ++$i) update($total, $one);
$fiber = new Fiber(static function () use (&$total) {
    update($total, static fn() => Fiber::suspend('waiting'));
});
var_dump($fiber->start(), $total);
update($total, $one);
$fiber->resume(7);
var_dump($total, $fiber->isTerminated());
