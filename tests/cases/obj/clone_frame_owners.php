<?php
#[AllowDynamicProperties]
final class CopyRecord {
    public int $single = 1;
    public int $shared = 2;
    public string $missing;
    public array $payload = [];
    public string $label = 'source';
    public ?object $peer = null;
    public int $total { get => $this->single + $this->shared; }
    public function __destruct() { echo "drop $this->label\n"; }
}

function copyRecord($text, $again, $rows, $same, $original, $fail) {
    $copy = clone $original;
    $copy->label = 'copy';
    $copy->single++;
    $copy->shared++;
    $copy->payload[0][] = $again;
    if (isset($copy->extra)) $copy->extra++;
    var_dump($original->total, $copy->total, isset($copy->missing), isset($unused),
             $original->extra ?? null, $copy->extra ?? null, $original->payload, $copy->payload);
    if ($fail) throw new Exception('unwind');
    return WeakReference::create($copy);
}

foreach ([false, true] as $dynamic) {
    $text = str_repeat("x\0", 3);
    $rows = [[$text]];
    $record = new CopyRecord();
    $record->payload = $rows;
    $tmp =& $record->single;
    unset($tmp);
    $alias =& $record->shared;
    if ($dynamic) {
        $record->extra = 40;
        $tmp =& $record->extra;
        unset($tmp);
    }
    $record->peer = new stdClass();
    $record->peer->self = $record->peer;
    foreach ([false, true, false] as $fail) {
        try {
            $weak = copyRecord($text, $text, $rows, $rows, $record, $fail);
            var_dump($weak->get());
        } catch (Exception $e) {
            echo $e->getMessage(), "\n";
        }
    }
    try {
        $alias = [];
    } catch (TypeError $e) {
        echo "still typed\n";
    }
    $weak = WeakReference::create($record->peer);
    unset($record);
    var_dump($alias, $weak->get() !== null);
    gc_collect_cycles();
    var_dump($weak->get());
    $alias = [];
    unset($alias);
}
