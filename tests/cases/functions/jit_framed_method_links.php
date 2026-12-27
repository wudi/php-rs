<?php
class FirstReceiver {
    public function call($a, $b, $c, $d, $e, $f, $g, $h) {
        static $count = 0;
        return [static::class, ++$count, $a, $b, $c, $d, $e, $f, $g, $h];
    }
}
class InheritedReceiver extends FirstReceiver {}
class SecondReceiver {
    public function call($a, $b, $c, $d, $e, $f, $g, $h, $i = 'default') {
        static $count = 0;
        if ($a < 0) throw new Exception;
        return [static::class, ++$count, $h, $g, $f, $e, $d, $c, $b, $a, $i];
    }
}
class MagicReceiver {
    public function __call($name, $args) { return [$name, $args]; }
}
function relay($o, $n) {
    static $seen = 0;
    ++$seen;
    return $o->call($n, 2, 3, 4, 5, 6, 7, 'v' . $n);
}
$first = new FirstReceiver;
$second = new SecondReceiver;
for ($i = 0; $i < 180; $i++) $last = relay($i % 2 ? $first : $second, $i);
var_dump($last);
$late = new InheritedReceiver;
for ($i = 0; $i < 180; $i++) $last = relay($late, $i);
var_dump($last, relay($second, 1), relay(new MagicReceiver, 2));
try { relay($second, -1); }
catch (Throwable $e) { echo $e->getTrace()[1]['function'], "\n"; }

class Constructed {
    public function __construct(public $a, public $b, public $c) {
        static $count = 0;
        ++$count;
        if ($a < 0) throw new Exception;
    }
    public function __destruct() {
        if ($this->a < 0) echo "failed construction released\n";
    }
}
function make($i) { return new Constructed($i, 'key', 'v' . $i); }
for ($i = 0; $i < 180; $i++) $o = make($i);
var_dump($o);
try { make(-1); }
catch (Throwable $e) { echo $e->getTrace()[1]['function'], "\n"; }
