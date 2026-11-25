<?php
// Writable frame locations must remain valid across diagnostic callbacks.
function grow_callback_stack(int $depth): int {
    return $depth ? grow_callback_stack($depth - 1) + 1 : 0;
}

function frame_location_reentry(int $initial, ...$extra): void {
    $warnings = [];
    set_error_handler(static function (int $level, string $message) use (&$warnings): bool {
        $warnings[] = [$level, $message, grow_callback_stack(32)];
        return true;
    });
    try {
        $text = 'prefix';
        $text .= [];
        $items = [];
        $items[1.5] = $initial;
        $items['missing'] += 2;
        ++$undefined;
        $variable = 'text';
        $$variable .= [];
        $reference =& $items;
        $reference['missing'] += 3;
        var_dump($text, $items, $undefined, $extra, $warnings);
    } finally {
        restore_error_handler();
    }
}

frame_location_reentry(7);
frame_location_reentry(9, 'extra');
