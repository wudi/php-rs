<?php
class MixedLink {
    public $next;
    public int $value = 1;
}
class MixedFinalizer extends MixedLink {
    function __construct(private string $name) {}
    function __destruct() {
        echo "drop $this->name ", gc_collect_cycles(), "\n";
        if ($this->name === 'first') {
            $GLOBALS['saved'] = $this->next;
        }
    }
}

function graphPass() {
    $outer = new WeakMap;
    $inner = new WeakMap;
    $key = new MixedLink;
    $key->next = [$key, $key];
    $alias =& $key->value;
    $inner[$key] = [$key, $inner];
    $outer[$inner] = $inner;
    $copy = clone $outer;
    $keyWatch = WeakReference::create($key);
    $mapWatch = WeakReference::create($inner);
    gc_collect_cycles();
    $alias += 2;
    var_dump($inner[$key][0]->value, $outer[$inner] === $inner);
    try {
        $alias = [];
    } catch (TypeError $e) {
        echo "typed\n";
    }
    $twin = clone $key;
    $twin->next = $twin;
    unset($key);
    gc_collect_cycles();
    var_dump($keyWatch->get() === null, count($inner));
    try {
        $alias = [];
    } catch (TypeError $e) {
        echo "still typed\n";
    }
    unset($twin);
    gc_collect_cycles();
    $alias = 'released';
    var_dump($alias);
    unset($inner);
    gc_collect_cycles();
    var_dump($mapWatch->get() === null, count($outer), count($copy));

    // Keep an unrelated map registered across destruction and the rerun.
    $first = new MixedFinalizer('first');
    $second = new MixedFinalizer('second');
    $first->next = $child = new MixedLink;
    $child->next = $first;
    $second->next = $second;
    $other = new MixedLink;
    $other->next = [$other];
    $watch = WeakReference::create($child);
    $gone = WeakReference::create($other);
    unset($first, $child, $second, $other);
    gc_collect_cycles();
    var_dump($watch->get() === $GLOBALS['saved'], $gone->get() === null);
    unset($GLOBALS['saved']);
    gc_collect_cycles();
    var_dump($watch->get() === null);
}
graphPass();
graphPass();
