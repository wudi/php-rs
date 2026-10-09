<?php
class A {
    public int $count = 0;
    public string $name = "";
    public ?int $opt = null;
    public function bump(): int { return ++$this->count; }
    public function label(): string { return $this->name . ":" . $this->count; }
    public function fail(): int { return "no"; }
}
$a = new A();
$a->name = "test";
echo $a->bump(), "|", $a->label(), "\n";
try { $a->count = "x"; } catch (TypeError $e) { echo "prop type caught\n"; }
try { $a->fail(); } catch (TypeError $e) { echo "return type caught\n"; }
