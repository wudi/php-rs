<?php
// iters: 200000
interface LinkTarget {}
class FirstTarget implements LinkTarget {}
class SecondTarget implements LinkTarget {}
class LinkHolder {
    public LinkTarget $link;
    public $item;
    public ?LinkTarget $next = null;
    public int $limit = 100000;
    public function setLink(LinkTarget $value): void { $this->link = $value; }
}

function measurePropertyTypes($mode, $n) {
    $holder = new LinkHolder;
    $a = new FirstTarget;
    $b = new FirstTarget;
    $other = new SecondTarget;
    $holder->limit = $mode === 'bound' ? $n : intdiv($n, 2);
    $sum = 0;
    if ($mode === 'alias' || $mode === 'detached') {
        $alias =& $holder->item;
        if ($mode === 'detached') unset($alias);
    }
    $start = hrtime(true);
    switch ($mode) {
        case 'class':
            for ($i = 0; $i < $n; ++$i) {
                $holder->link = $a;
                $holder->link = $b;
            }
            $expected = $holder->link === $b;
            break;
        case 'nullable':
            for ($i = 0; $i < $n; ++$i) {
                $holder->next = $a;
                $holder->next = null;
            }
            $expected = $holder->next === null;
            break;
        case 'setter':
            for ($i = 0; $i < $n; ++$i) $holder->setLink($a);
            $expected = $holder->link === $a;
            break;
        case 'alternate':
            for ($i = 0; $i < $n; ++$i) $holder->link = ($i & 1) ? $other : $a;
            $expected = $holder->link === $other;
            break;
        case 'alias':
        case 'detached':
            for ($i = 0; $i < $n; ++$i) $holder->item = $i;
            $expected = $holder->item === $n - 1 && ($mode === 'detached' || $alias === $n - 1);
            break;
        case 'comparison':
            for ($i = 0; $i < $n; ++$i) {
                $within = $i < $holder->limit;
                $sum += (int) $within;
            }
            $expected = $sum === intdiv($n, 2);
            break;
        case 'less':
            for ($i = 0; $i < $n; ++$i) {
                if ($i < $holder->limit) ++$sum;
            }
            $expected = $sum === intdiv($n, 2);
            break;
        case 'at-most':
            for ($i = 0; $i < $n; ++$i) {
                if ($holder->limit <= $i) ++$sum;
            }
            $expected = $sum === intdiv($n, 2);
            break;
        case 'bound':
            for ($i = 0; $i < $holder->limit; ++$i) ++$sum;
            $expected = $sum === $n;
            break;
        default:
            throw new InvalidArgumentException($mode);
    }
    $elapsed = hrtime(true) - $start;
    if (!$expected) throw new LogicException('Unexpected property value');
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'class';
measurePropertyTypes($mode, 400);
echo measurePropertyTypes($mode, 200000), "\n";
