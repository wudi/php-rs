<?php
#[AllowDynamicProperties]
final class FrameRecord {
    public int $number = 3;
    public array $rows = [];
    public string $uninitialized;
    public int $doubled { get => 2 * $this->number; }
    public function __destruct() { echo "release ", $this->label, "\n"; }
}

function visitFrame($empty, $byte, $text, &$owner, $fail) {
    $record = new FrameRecord();
    $record->label = 'original';
    $owner['value'] =& $record->number;
    $record->rows = [[$empty, $byte, $text]];
    $copy = clone $record;
    $copy->label = 'copy';
    $copy->rows[0][] = 'extra';
    $copy->number++;
    var_dump(isset($late), isset($copy->uninitialized), $record->doubled, $record->rows);
    if ($fail) {
        throw new Exception('unwind');
    }
    $late = [$record, ['same' => $record], [[$copy]]];
    return $late;
}

foreach ([false, true, false] as $fail) {
    $owner = [];
    try {
        $kept = visitFrame('', chr(255), str_repeat('xy', 8), $owner, $fail);
        try {
            $owner['value'] = [];
        } catch (TypeError $e) {
            echo "typed\n";
        }
        unset($kept);
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
    var_dump($owner['value']);
    $owner['value'] = [];
    var_dump($owner);
}
