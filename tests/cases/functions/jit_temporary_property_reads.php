<?php
class SourceA {
    public $value = 'a';
}
class SourceB {
    public $pad = 17;
    public $value = 'b';
}
class SourceHook {
    public int $reads = 0;
    public string $value {
        get { ++$this->reads; return 'hook'; }
    }
}
class SourceStatic {
    public static $value = 'static';
    public function __get($key) { return "magic-$key"; }
}
class SourceLast {
    public $value = 'owned';
    public function __destruct() { echo "release\n"; }
}
class SourceBox {
    public function __construct(public $item) {}
    public function item() { return $this->item; }
}
function readBox($box) { return $box->item()->value; }
function readLocal($item) { return $item->value; }
function readFactory($make) { return $make()->value; }

$a = new SourceA;
$b = new SourceB;
$box = new SourceBox($a);
$borrow = static fn() => $a;
$sum = '';
for ($i = 0; $i < 150; ++$i) {
    $box->item = $i % 2 ? $a : $b;
    $sum .= readBox($box) . readLocal($box->item) . readFactory($borrow);
}
var_dump(strlen($sum), substr($sum, -6));
$alias =& $a->value;
$alias = 'changed';
var_dump(readBox($box), readLocal($a));
$box->item = $hook = new SourceHook;
var_dump(readBox($box), readLocal($hook), $hook->reads);
set_error_handler(static function ($level, $message) { echo $message, "\n"; });
$box->item = new SourceStatic;
var_dump(readBox($box), readLocal($box->item));
unset($b->value);
$box->item = $b;
var_dump(readBox($box), readLocal($b));
restore_error_handler();
var_dump(readFactory(static fn() => new SourceLast));
