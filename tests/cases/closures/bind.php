<?php
class C { private string $s = "secret"; public function getS(): string { return $this->s; } }
$c = new C();
$cl = Closure::bind(function () { return $this->s; }, $c, C::class);
echo $cl(), "\n";
$cl2 = Closure::bind(fn() => $this->getS(), $c, "C");
echo $cl2(), "\n";
echo is_callable($cl) ? "callable" : "no", "\n";
