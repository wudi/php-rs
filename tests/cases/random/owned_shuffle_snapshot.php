<?php
// User engines can reenter and throw while the mutable shuffle snapshot lives.
$events = [];
class ShuffleSnapshotItem {
    public function __construct(public int $id) {}
    public function __destruct() { global $events; $events[] = 'drop'.$this->id; }
}
class ShuffleSnapshotEngine implements Random\Engine {
    public function __construct(private int $remaining) {}
    public function generate(): string {
        global $input, $events;
        $input = [];
        $events[] = 'generate';
        if ($this->remaining-- === 0) throw new Exception('snapshot engine stopped');
        return "\x01\x00\x00\x00\x00\x00\x00\x00";
    }
}
foreach ([0,1] as $allowed) {
    $input = [new ShuffleSnapshotItem(0), new ShuffleSnapshotItem(1), new ShuffleSnapshotItem(2), new ShuffleSnapshotItem(3), new ShuffleSnapshotItem(4)];
    unset($input[1]);
    $events = [];
    try { (new Random\Randomizer(new ShuffleSnapshotEngine($allowed)))->shuffleArray($input); }
    catch (Exception $exception) { echo $exception->getMessage(), "\n"; }
    unset($exception);
    gc_collect_cycles();
    echo count($input), ':', implode(',', $events), "\n";
}
