<?php
class Wallet {
    public private(set) int $balance = 100;
    public function withdraw(int $amt): int {
        $this->balance -= $amt;
        return $this->balance;
    }
}
$w = new Wallet();
echo $w->balance, "\n";
echo $w->withdraw(30), "\n";
try { $w->balance = 999; } catch (Error $e) { echo "write blocked\n"; }
class Doc {
    public protected(set) string $title = "t";
    public function setTitle(string $t): void { $this->title = $t; }
}
$d = new Doc();
echo $d->title, "|", $d->setTitle("T"), $d->title, "\n";
