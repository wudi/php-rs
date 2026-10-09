<?php
class Price {
    public int $cents = 0 {
        get => $this->cents;
        set (int $v) { $this->cents = $v * 100; }
    }
}
$p = new Price();
$p->cents = 5;
echo $p->cents, "\n";
