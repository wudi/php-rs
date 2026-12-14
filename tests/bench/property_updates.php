<?php
// iters: 300000
class PropertyCounter {
    public int $n = 0;

    function measure($mode, $limit) {
        $this->n = 0;
        $last = 0;
        $step = 2;
        $start = hrtime(true);
        switch ($mode) {
            case 'prefix':
                for ($i = 0; $i < $limit; ++$i) ++$this->n;
                $expected = $limit;
                break;
            case 'postfix':
                for ($i = 0; $i < $limit; ++$i) $last = $this->n++;
                $expected = $limit;
                if ($last !== $limit - 1) throw new LogicException('postfix');
                break;
            case 'compound':
                for ($i = 0; $i < $limit; ++$i) $this->n += $step;
                $expected = 2 * $limit;
                break;
            case 'temporary':
                for ($i = 0; $i < $limit; ++$i) $last = ($this->n += $i & 3);
                $expected = intdiv($limit, 4) * 6;
                if ($last !== $expected) throw new LogicException('temporary');
                break;
            case 'local':
                $counter = $this;
                for ($i = 0; $i < $limit; ++$i) --$counter->n;
                $expected = -$limit;
                break;
            default:
                throw new InvalidArgumentException($mode);
        }
        $elapsed = hrtime(true) - $start;
        if ($this->n !== $expected) throw new LogicException("Unexpected count $this->n");
        return $elapsed / $limit;
    }
}
$counter = new PropertyCounter;
$mode = $argv[1] ?? 'prefix';
$counter->measure($mode, 400);
echo $counter->measure($mode, 300000), "\n";
