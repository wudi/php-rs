<?php
class CheckedMethodTarget {
    public int $value = 5;
    public int $calls = 0;

    public function update(int $offset): int {
        ++$this->calls;
        return $this->value + $offset;
    }

    public function forward(int $offset): int {
        return $this->update($offset) * 2;
    }
}

class CheckedMethodOverride extends CheckedMethodTarget {
    public function update(int $offset): int {
        return $offset + 100;
    }
}

function checkedCallMethod(CheckedMethodTarget $target, int $offset): int {
    return $target->update($offset) + 1;
}

$target = new CheckedMethodTarget;
$sum = 0;
for ($i = 0; $i < 48; ++$i) {
    $sum += checkedCallMethod($target, $i) + $target->forward($i);
}
var_dump($sum, $target->calls);

$override = new CheckedMethodOverride;
var_dump(checkedCallMethod($override, 5), $override->forward(5));

$target->value = PHP_INT_MAX;
foreach (['function', 'method'] as $call) {
    try {
        if ($call === 'function') {
            checkedCallMethod($target, 1);
        } else {
            $target->forward(1);
        }
    } catch (TypeError $error) {
        echo $error->getMessage(), "\n";
    }
}
var_dump($target->calls);
