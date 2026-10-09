<?php
class A {
    public function pub() { return "pub"; }
    protected function prot() { return "prot"; }
    private function priv() { return "priv"; }
    public function callAll(): string {
        return $this->pub() . $this->prot() . $this->priv();
    }
    private int $secret = 1;
    public function readSecret(): int { return $this->secret; }
}
$a = new A();
echo $a->pub(), "|", $a->callAll(), "|", $a->readSecret(), "\n";
try { $a->prot(); } catch (Error $e) { echo "prot blocked\n"; }
try { $a->priv(); } catch (Error $e) { echo "priv blocked\n"; }
try { $a->secret = 5; } catch (Error $e) { echo "prop blocked\n"; }
class B extends A {
    public function useProt(): string { return $this->prot(); }
}
echo (new B())->useProt(), "\n";
