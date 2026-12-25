<?php
// Check the PHP owner count at a cold exit after each call site gets hot.
class ReceiverProbe {
    public function observe(): Closure {
        return function (int $i): int {
            if ($i === 101) {
                ob_start();
                debug_zval_dump($this);
                preg_match('/refcount\(\d+\)/', ob_get_clean(), $matches);
                echo $matches[0], "\n";
            }
            return $i;
        };
    }
    public function read(int $i): int {
        if ($i === 101) {
            ob_start();
            debug_zval_dump($this);
            preg_match('/refcount\(\d+\)/', ob_get_clean(), $matches);
            echo $matches[0], "\n";
        }
        return $i + 2;
    }
    public function forward(int $i): int {
        return $this->read($i) + 1;
    }
    public function exercise(): int {
        $sum = 0;
        for ($i = 0; $i < 120; ++$i) {
            $sum += $this->read($i + 1);
            $sum += $this->read($i);
            $sum += $this->forward($i);
            $sum += $this->read($this->read($i));
        }
        $alias = $this;
        for ($i = 0; $i < 120; ++$i) {
            $sum += $alias->read($i);
        }
        return $sum;
    }
}

$receiver = new ReceiverProbe;
for ($i = 0; $i < 120; ++$i) {
    $value = $receiver->read($i);
    $other = (new ReceiverProbe)->read($i);
}
echo $value, ' ', $other, "\n";
echo $receiver->exercise(), "\n";

$bound = $receiver->observe();
$second = new ReceiverProbe;
$rebound = $bound->bindTo($second);
$method = Closure::fromCallable([$second, 'read']);
for ($i = 0; $i < 120; ++$i) {
    $a = $bound($i + 1);
    $b = $rebound($i);
    $c = $method($i);
    $d = $bound->call($second, $i);
}
echo "$a $b $c $d\n";

// Only releasing the closure itself can enqueue a root here.
for ($i = 0; $i < 2; ++$i) {
    gc_collect_cycles();
    $before = gc_status()['roots'];
    $a = $bound($i);
    echo gc_status()['roots'] - $before, ' ';
    gc_collect_cycles();
    $before = gc_status()['roots'];
    $b = $method($i);
    echo gc_status()['roots'] - $before, "\n";
}
