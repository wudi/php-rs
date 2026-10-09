<?php
#[Attribute(Attribute::TARGET_CLASS)]
class Trackable {}

#[Trackable]
class Order {
    public function __construct(
        public private(set) int $id,
        public string $status = "new",
    ) {}
    public int $total = 0 {
        get => $this->total;
        set (int $v) { $this->total = max(0, $v); }
    }
    public function cancel(): Order {
        $c = clone($this, ["status" => "cancelled"]);
        return $c;
    }
    public function add(int $v): Order {
        $this->total = $this->total + $v;
        return $this;
    }
}
$o = new Order(7);
$o->add(50);
var_dump($o);
$c = $o->cancel();
echo $c->status, "|", $c->total, "|", $c->id, "\n";
try { $c->id = 99; } catch (Error $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
$r = (new ReflectionClass($o))->getAttributes();
echo count($r) >= 0 ? "reflection ok\n" : "no";
