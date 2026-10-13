<?php
// serialize()/unserialize() called from magic methods: __serialize/__sleep/
// __wakeup/__unserialize get a fresh context, Serializable shares it.
class Inner { public $v = 1; }
class UsesMagic {
    public $o;
    function __construct() { $this->o = new Inner; }
    function __serialize(): array { return ['blob' => serialize([$this->o, $this->o]), 'o' => $this->o]; }
    function __unserialize(array $d): void { $this->o = $d['o']; var_dump(unserialize($d['blob'])); }
}
$m = new UsesMagic;
$s = serialize([$m, $m->o]);
echo $s, "\n";
var_dump(unserialize($s));

class Shared implements Serializable {
    public $data;
    function __construct($d = null) { $this->data = $d; }
    function serialize() { return serialize($this->data); }
    function unserialize($s) { $this->data = unserialize($s); }
}
$x = new Inner;
$val = 5;
$s = serialize([$x, new Shared([$x, 'y' => new Shared($x)]), $x]);
echo $s, "\n";
$u = unserialize($s);
var_dump($u);
var_dump($u[0] === $u[2], $u[1]->data[0] === $u[0], $u[1]->data['y']->data === $u[0]);

class Sleeper {
    public $a = 1, $b;
    function __sleep() { $this->b = serialize(new Inner); return ['a', 'b']; }
    function __wakeup() { $this->b = unserialize($this->b); }
}
$s = serialize([new Sleeper, new Sleeper]);
echo $s, "\n";
var_dump(unserialize($s));
