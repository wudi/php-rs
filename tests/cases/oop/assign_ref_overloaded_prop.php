<?php
// $o->p =& $r on a magic/hooked property: the getter runs first, then the
// engine refuses to bind its value (zend_execute.c:3678).
class Magic {
    public $data = [];
    public function __get($n) {
        echo "get $n\n";
        return $this->data[$n] ?? null;
    }
    public function __set($n, $v) {
        $this->data[$n] = $v;
    }
}
$m = new Magic;
$m->x = 1;
try {
    $m->x =& $r;
} catch (Error $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}

class Hooked {
    public $p {
        &get {
            echo "hook get\n";
            return $this->p;
        }
    }
}
$h = new Hooked;
$h->p = 7;
try {
    $h->p =& $r;
} catch (Error $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}

// a plain slot still binds
class Plain {
    public $v = 1;
}
$p = new Plain;
$p->v =& $r;
$r = 9;
var_dump($p->v);

// the element case keeps its own message
class Box {
    public $arr = [1];
}
$b = new Box;
try {
    $b->arr[0] =& $r;
    echo "ok\n";
} catch (Error $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
