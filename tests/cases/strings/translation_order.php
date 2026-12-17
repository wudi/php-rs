<?php
class TranslationRule {
    private int $calls = 0;
    public function __construct(private string $text) {}
    public function __toString(): string {
        global $later;
        $later = 'changed';
        echo $this->text, ++$this->calls, "\n";
        if ($this->text === 'throw') {
            throw new Exception('stop');
        }
        return $this->text;
    }
}

$later = 'old';
$map = ['a' => new TranslationRule('short'), 'aa' => new TranslationRule('long'),
        'b' => &$later, 'z' => new TranslationRule('throw')];
var_dump(strtr('aabaaba', $map));
try {
    strtr('za', $map);
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
$s = str_repeat('none', 2);
$r = strtr($s, $map);
debug_zval_dump($s, $r);
var_dump(strtr("1230123-3\0", [1 => 'one', 12 => 'two', '012' => 'three', -3 => 'four', "\0" => 'end']));
var_dump(strtr('abc', ['a' => '', 'b' => '', 'c' => '']));
set_error_handler(function ($severity, $message) { echo $message, "\n"; });
var_dump(strtr('abc', ['' => new TranslationRule('throw'), 'ab' => 'x', 'abc' => 'ok']));
restore_error_handler();
