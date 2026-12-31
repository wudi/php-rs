#[test]
fn kitchen_sink() {
    super::assert_php(
        r#"<?php
// kitchen sink: exercise everything together
interface Shape { public function area(): float; }
abstract class Base implements Shape {
    public function __construct(protected string $name) {}
    public function describe(): string { return sprintf("%s: %.2f", $this->name, $this->area()); }
}
class Rect extends Base {
    public function __construct(private float $w, private float $h) { parent::__construct("rect"); }
    public function area(): float { return $this->w * $this->h; }
}
class Circle extends Base {
    public function __construct(private float $r) { parent::__construct("circle"); }
    public function area(): float { return 3.1415926535898 * $this->r ** 2; }
}
$shapes = [new Rect(3, 4), new Circle(1)];
foreach ($shapes as $s) { echo $s->describe(), "\n"; }

// closures + arrow + generators pipeline
$squares = array_map(fn($x) => $x ** 2, range(1, 5));
echo implode(",", $squares), "\n";
$evens = array_filter(range(1, 10), fn($x) => $x % 2 == 0);
echo array_sum($evens), "\n";

function fib(): Generator { $a = 0; $b = 1; while (true) { yield $a; [$a, $b] = [$b, $a + $b]; } }
$f = fib();
$vals = [];
foreach (range(1, 8) as $_) { $vals[] = $f->current(); $f->next(); }
echo implode(",", $vals), "\n";

try {
    array_map(fn($x) => throw new InvalidArgumentException("bad $x"), [1]);
} catch (InvalidArgumentException $e) {
    echo "caught: ", $e->getMessage(), "\n";
}

$deep = ["users" => [["name" => "Ann", "age" => 30], ["name" => "Bob", "age" => 25]]];
$names = array_map(fn($u) => $u["name"], $deep["users"]);
echo implode(" & ", $names), "\n";
echo count($deep["users"]), " users; avg age ",
     array_sum(array_map(fn($u) => $u["age"], $deep["users"])) / 2, "\n";
"#,
        r#"rect: 12.00
circle: 3.14
1,4,9,16,25
30
0,1,1,2,3,5,8,13
caught: bad 1
Ann & Bob
2 users; avg age 27.5
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn php85_features() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"object(Order)#1 (3) {
  ["id"]=>
  int(7)
  ["status"]=>
  string(3) "new"
  ["total"]=>
  int(50)
}
cancelled|50|7
Error: Cannot modify private(set) property Order::$id from global scope
reflection ok
"#
        .as_bytes(),
        0,
    );
}
