<?php
// Pending, suspended and reentrant calls must each own their arguments.
function readSlots($first, $second = 'default') {
    if ($second === 'set') {
        $local = $first;
    }
    return [$first, $second, $local ?? null, func_num_args()];
}
class SlotWitness {
    function __construct(public string $id) {}
    function __destruct() {
        echo 'drop ', $this->id, ' ', json_encode(readSlots('during')), "\n";
    }
}
function failSend() { throw new Exception('send'); }
function parkSlots($id, $value) {
    $local = new SlotWitness($id);
    Fiber::suspend(readSlots($value, 'set'));
    return readSlots($value);
}
for ($i = 0; $i < 3; ++$i) {
    $fiber = new Fiber(fn() => parkSlots("park$i", $i));
    echo json_encode($fiber->start()), "\n";
    try {
        readSlots(new SlotWitness("pending$i"), failSend());
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
    echo json_encode(readSlots(readSlots($i, 'set'), readSlots($i))), "\n";
    echo json_encode(readSlots($i, 'extra', new SlotWitness("extra$i"))), "\n";
    $fiber->resume();
    echo json_encode($fiber->getReturn()), "\n";
}
