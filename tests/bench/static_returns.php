<?php
// Exercise non-leaf methods so the method JIT sees the return check.
class CursorBase {
    public int $position = 0;
    public function advance(int $by): static {
        $this->position += $by;
        return $this;
    }
    public function choose($other): static {
        ++$this->position;
        return $other;
    }
    public function optional($other): ?static {
        ++$this->position;
        return $other;
    }
    public function framed($other): static {
        try { return $other; }
        finally { ++$this->position; }
    }
    public function control(int $by): self {
        $this->position += $by;
        return $this;
    }
}
class CursorChild extends CursorBase {}

$a = new CursorBase;
$b = new CursorBase;
$c = new CursorChild;
$n = 160000;
$t = hrtime(true);
switch ($argv[1]) {
    case 'chain':
        for ($i = 0; $i < $n; ++$i) $a->advance(1)->advance(2)->advance(3);
        break;
    case 'peer':
        for ($i = 0; $i < $n; ++$i) $a->choose($b)->choose($a);
        break;
    case 'nullable':
        for ($i = 0; $i < $n; ++$i) $a->optional($i % 2 ? $b : null)?->advance(1);
        break;
    case 'framed':
        for ($i = 0; $i < $n; ++$i) $a->framed($b)->framed($a);
        break;
    case 'subclass':
        for ($i = 0; $i < $n; ++$i) $a->choose($c)->advance(1);
        break;
    case 'control':
        for ($i = 0; $i < $n; ++$i) $a->control(1)->control(2)->control(3);
        break;
}
$ns = (hrtime(true) - $t) / $n;
echo $a->position, '/', $b->position, '/', $c->position, ' ', $ns, "\n";
