<?php
#[AllowDynamicProperties]
final class RetiringOwner {
    public int $value = 7;
    public string $missing;
    public string $tag {
        set => strtoupper($value);
    }
    public function __destruct() {
        echo "drop $this->tag $this->value\n";
    }
}

function retireOwners(&$escaped, bool $throw) {
    var_dump(isset($later));
    $text = str_repeat("x\0", 17);
    $a = new RetiringOwner;
    $a->tag = 'first';
    $escaped['slot'] =& $a->value;
    $a->rows = [['text' => $text], &$escaped['slot']];
    $b = clone $a;
    $b->tag = 'second';
    $b->rows[0]['text'][0] = 'y';
    $b->value++;
    $later = [$a, $b, $a];
    $again = $later;
    var_dump(isset($b->missing), $a->value, $b->rows[1],
        $a->rows[0]['text'][0], $b->rows[0]['text'][0]);
    if ($throw) {
        throw new Exception('unwind');
    }
    return $again[1];
}

foreach ([false, true, false] as $fail) {
    $escaped = [];
    try {
        $kept = retireOwners($escaped, $fail);
        try {
            $kept->rows[1] = [];
        } catch (TypeError $e) {
            echo "typed\n";
        }
        unset($kept);
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
    var_dump($escaped['slot']);
    $escaped['slot'] = 'released';
    var_dump($escaped['slot']);
}

function leaveCycle() {
    $node = new RetiringOwner;
    $node->tag = 'cycle';
    $node->loop = [$node, $node];
    $alias = $node;
    return WeakReference::create($alias);
}

$weak = leaveCycle();
var_dump($weak->get() !== null);
gc_collect_cycles();
var_dump($weak->get());
