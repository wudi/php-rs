<?php
function plainFrame($text, $input, $n) {
    $literal = 'literal';
    $alias = $text;
    $sole = str_repeat($text, 5);
    $packed = [null, false, $n, 1.5, $literal, $alias];
    $table = [$text . $n => $alias, $n => str_repeat($text, 2)];
    $shared = $input;
    $copy = $shared;
    $copy[$alias] = $n;
    return strlen($sole) + strlen($table[$n]) + $copy[$packed[5]];
}

class CleanupObserver {
    public function __construct(private string $name, private bool $fail = false) {}

    public function __destruct() {
        echo "drop ", $this->name, "\n";
        if ($this->name === 'inside') {
            echo "reenter ", plainFrame(str_repeat('xy', 2), [1, 2], 3), "\n";
        }
        if ($this->fail) {
            throw new RuntimeException($this->name);
        }
    }
}

function retireFrame($text, $input, $bodyThrows, $dropThrows, $shared, &$out) {
    $dynamic = $text . $text;
    $only = str_repeat($dynamic, 3);
    $plain = [$text => $dynamic, 'fixed' => 4, 7 => $only];
    $first = new CleanupObserver('first');
    $nested = [[new CleanupObserver('inside', $dropThrows)], new CleanupObserver('sibling')];
    $alias =& $out;
    $alias = $plain['fixed'] + count($input);
    $last = new CleanupObserver('last');
    if ($bodyThrows) {
        throw new LogicException('body');
    }
    return $only;
}

$text = str_repeat('ab', 2);
$input = [$text => 0, '' => null, 2 => false, $text . 'key' => 4];
unset($input[2]);
foreach ([false, true] as $bodyThrows) {
    foreach ([false, true] as $dropThrows) {
        $owner = new CleanupObserver('shared');
        $out = null;
        try {
            echo retireFrame($text, $input, $bodyThrows, $dropThrows, $owner, $out), "\n";
        } catch (Throwable $e) {
            do {
                echo get_class($e), " ", $e->getMessage(), "\n";
            } while ($e = $e->getPrevious());
        }
        var_dump($out);
        unset($owner);
    }
}

function sumArguments($a, $b, $c) {
    return $a + $b + $c;
}

function nestedSends($text, $input, $i) {
    return sumArguments(plainFrame($text, $input, $i), $input[$text], $i);
}

function repeatFrames($text, $input) {
    $sum = 0;
    for ($i = 0; $i < 128; ++$i) {
        $sum += nestedSends($text, $input, $i);
    }
    return $sum;
}

var_dump(repeatFrames($text, $input));
memory_reset_peak_usage();
$before = memory_get_usage();
repeatFrames($text, $input);
var_dump(memory_get_usage() - $before, memory_get_peak_usage() > $before);
var_dump($text, $input);
