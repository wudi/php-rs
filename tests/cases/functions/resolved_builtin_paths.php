<?php
namespace Predicates {
    function matches($v) {
        return [is_array($v), is_string($v), is_null($v), is_bool($v), is_int($v),
            is_float($v), is_object($v), is_scalar($v)];
    }
    foreach ([[], [], [], null, false, true, 1, 1.5, "0", new \stdClass, fopen('php://memory', 'r')] as $v) {
        echo json_encode(matches($v)), "\n";
    }
    $alias =& $v;
    $alias = ["changed"];
    echo json_encode(matches($v)), "\n";
    function undefinedLocal($defined) {
        if ($defined) $x = [];
        return is_array($x);
    }
    set_error_handler(function ($level, $message) { echo $message, "\n"; });
    foreach ([true, true, true, false] as $defined) var_dump(undefinedLocal($defined));
    restore_error_handler();
}
namespace Custom {
    function is_array($value) { return "custom"; }
    function identify($value) { return is_array($value); }
    for ($i = 0; $i < 5; $i++) var_dump(identify([]));
}
namespace {
    class Window {
        public $text = "abc\0dxy";
        public $offset = 0;
        function scan($mask) {
            return [
                strspn($this->text, $mask, $this->offset, 3),
                strcspn($this->text, "\0", $this->offset),
                strpos($this->text, "d", $this->offset),
            ];
        }
        function __get($key) { echo "get ", $key, "\n"; return "dc"; }
    }
    $w = new Window;
    foreach ([0, 0, 1, -2, 7, 8] as $offset) {
        $w->offset = $offset;
        try { var_dump($w->scan("abc")); }
        catch (ValueError $e) { echo $e->getMessage(), "\n"; }
    }
    $w->offset = 0;
    $text =& $w->text;
    $text = "dddd";
    var_dump($w->scan("d"));
    unset($w->text);
    var_dump($w->scan("d"));
}
