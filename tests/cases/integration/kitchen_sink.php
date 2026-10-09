<?php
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
