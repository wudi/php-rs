<?php
// Resolve more receiver classes than the method cache retains, then take
// a slow arithmetic path inside the original method.
class Adder {
    public function add($x) {
        $x += 1;
        $x += 2;
        $x += 3;
        return $x;
    }
}
class Second extends Adder {}
class Third extends Adder {}
class Fourth extends Adder {}
class Fifth extends Adder {}

function calculate($receiver, $x) { return $receiver->add($x); }
$first = new Adder;
foreach ([$first, $first, $first, new Second, new Third, new Fourth, new Fifth, $first] as $i => $receiver) {
    var_dump(calculate($receiver, $i === 7 ? "42" : $i));
}

// Binding a closure changes which method the same receiver exposes.
class Secret {
    private $number = 7;
    private function read() { return $this->number; }
}
$read = static function ($o) { return $o->read(); };
$allowed = $read->bindTo(null, Secret::class);
$secret = new Secret;
for ($i = 0; $i < 5; ++$i) {
    var_dump($allowed($secret));
}
try {
    var_dump($read($secret));
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
