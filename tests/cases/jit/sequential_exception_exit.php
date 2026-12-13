<?php
// A throwing fallback must exit at the throwing opcode, without executing
// the next instruction or replaying a conversion or error handler.
class IntSlot { public int $value = 7; }
class ThrowingText {
    public int $calls = 0;
    function __toString(): string {
        ++$this->calls;
        throw new RuntimeException('conversion');
    }
}
function assignText(&$value) {
    try {
        $value = 'text';
        echo 'assigned';
    } catch (TypeError $e) {
        return 1;
    }
    return 0;
}
function concatenate($value) {
    try {
        $text = 'prefix' . $value;
        echo $text;
    } catch (RuntimeException $e) {
        return 1;
    }
    return 0;
}
function takeArgument($value) { echo 'received'; }
function sendMissing() {
    try {
        takeArgument($missing);
        echo 'sent';
    } catch (RuntimeException $e) {
        return 1;
    }
    return 0;
}
$owner = new IntSlot;
$alias =& $owner->value;
$text = new ThrowingText;
$warnings = $caught = 0;
set_error_handler(function () use (&$warnings) {
    ++$warnings;
    throw new RuntimeException('missing');
});
for ($i = 0; $i < 200; ++$i) {
    $caught += assignText($alias);
    $caught += concatenate($text);
    $caught += sendMissing();
}
restore_error_handler();
var_dump($owner->value, $text->calls, $warnings, $caught);
