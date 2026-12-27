<?php
class Record {
    private int $offset = 2;
    public int $number {
        set {
            if ($value < 0) {
                $this->inspect();
                throw new RuntimeException("negative $value");
            }
            $this->number = $value + $this->offset;
        }
    }
    private function inspect(): void {
        $hook = debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS, 2)[1];
        echo $hook['class'], '::', $hook['function'], ' ', $this->number, "\n";
    }
}

class ChildRecord extends Record {}

function writeNumber(Record $record, $value) {
    return $record->number = $value;
}

foreach ([new Record, new ChildRecord] as $record) {
    for ($i = 0; $i < 150; ++$i) {
        writeNumber($record, $i);
    }
    var_dump($record->number);
    foreach ([-1, '45', [], 8] as $value) {
        try {
            var_dump(writeNumber($record, $value));
        } catch (Throwable $e) {
            echo $e::class, ': ', $e->getMessage(), "\n";
        }
        var_dump($record->number);
    }
}
