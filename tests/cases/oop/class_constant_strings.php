<?php
class ConstantStrings {
    const WORD = 'blue';
    const JOIN = 'blue' . ' ' . ('red' . '!');
    const BLANK = '';
    const COPY = self::WORD;
    const BYTES = "\0" . "\xff";
    #[Deprecated] const LABEL = 'a' . 'b';
    #[Deprecated] const LATE = RUNTIME_WORD . 'c';
    public function check($v = self::LABEL, $w = self::LATE) { var_dump($v, $w); }
}
define('RUNTIME_WORD', str_repeat('y', 3));
set_error_handler(function ($level, $message) { echo "$message\n"; });
debug_zval_dump(ConstantStrings::WORD, ConstantStrings::JOIN, ConstantStrings::BLANK, ConstantStrings::COPY);
var_dump(bin2hex(ConstantStrings::BYTES));
$c = new ConstantStrings;
$c->check();
$c->check();
restore_error_handler();
