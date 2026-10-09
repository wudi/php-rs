<?php
class Money {
    public function __construct(private int $cents) {}
    public function __toString(): string { return "$" . number_format($this->cents / 100, 2); }
    public function __invoke(int $x): int { return $this->cents * $x; }
}
$m = new Money(1050);
echo $m, "|", $m(2), "\n";
class Proxy {
    public array $data = [];
    public function __get(string $n) { return $this->data[$n] ?? "[$n]"; }
    public function __set(string $n, $v): void { $this->data[$n] = $v; }
    public function __isset(string $n): bool { return isset($this->data[$n]); }
    public function __unset(string $n): void { unset($this->data[$n]); }
}
$p = new Proxy();
$p->name = "Ann";
echo $p->name, "|", $p->missing, "\n";
$c = clone $m;
echo $c, "\n";

// __call / __callStatic + undefined-call Errors
try { nosuchfn(1); } catch (Error $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
class NoM { }
try { (new NoM())->m(1); } catch (Error $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { NoM::sm(); } catch (Error $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
class WithCall { function __call($n, $a) { return "call:$n:" . implode(",", $a); } }
echo (new WithCall())->whatever(1, 2), "\n";
class WithStatic { static function __callStatic($n, $a) { return "static:$n"; } }
echo WithStatic::go(), "\n";
