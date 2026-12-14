<?php
namespace PropertyArguments;

class Window {
    public $text = "\0 abcd,ef";
    public $start = 2;
    public $length = 4;
    public $captures;
    private $prefix = 'ab';
    function check() {
        var_dump(str_starts_with($this->text, $this->prefix));
        var_dump(substr($this->text, $this->start, $this->length));
    }
}
class Magic {
    public function __get($key) {
        echo "get $key\n";
        return ['text' => 'xy,a', 'start' => 1, 'length' => 2][$key];
    }
}
class Hook {
    public $text = 'initial';
    public int $start { get { echo "start\n"; $this->text = 'after'; return 1; } }
    public int $length = 3;
}
function inspectWindow($box, $offset) {
    try {
        var_dump(substr($box->text, $offset->start, $box->length));
        var_dump(strpos($box->text, ',', $offset->start));
        var_dump(strcspn($box->text, ",\0", $offset->start, $box->length));
    } catch (\Throwable $e) {
        echo $e->getMessage(), "\n";
    }
}
$w = new Window;
$second = new Window;
for ($i = 0; $i < 4; ++$i) {
    $w->check();
    inspectWindow($w, $second);
    var_dump(strspn($w->text, "\0 a", 0, $w->length), trim($w->text));
    var_dump(substr(length: $w->length, string: $w->text, offset: $w->start));
    preg_match('/(a.)/', $w->text, $w->captures);
    var_dump($w->captures);
    $w->length = $i;
    $second->start = $i;
}
$hook = new Hook;
inspectWindow($hook, $hook);
$magic = new Magic;
inspectWindow($magic, $magic);
$alias =& $second->start;
foreach ([-1, 0, '2', PHP_INT_MAX, []] as $alias) inspectWindow($w, $second);
unset($alias, $second->start);
set_error_handler(function ($level, $message) { echo "$message\n"; });
inspectWindow($w, $second);
restore_error_handler();
function strtolower(&$s) { return $s = 'replaced'; }
for ($i = 0; $i < 3; ++$i) var_dump(strtolower($w->text), $w->text);
