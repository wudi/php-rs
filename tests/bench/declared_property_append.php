<?php
class AppendBench
{
    public array $items = [];

    public function add($value): void
    {
        $this->items[] = $value;
    }
}

$o = new AppendBench();
for ($i = 0; $i < 1000000; ++$i) {
    $o->add($i);
}
echo count($o->items), "\n";
