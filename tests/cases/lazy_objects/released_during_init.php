<?php
// The initializer dropping the last real reference releases the object during
// initialization; the error it raises replaces whatever the initializer did.
class C {
    public $s;
    public function __destruct() {
        var_dump(__METHOD__);
    }
}

$r = new ReflectionClass(C::class);

print "# Ghost:\n";
$o = $r->newLazyGhost(function ($obj) {
    global $o;
    $o = null;
});
$p = new stdClass;
try {
    $o->s = $p;
} catch (Error $e) {
    printf("%s: %s\n", $e::class, $e->getMessage());
}

print "# Proxy:\n";
$o = $r->newLazyProxy(function ($obj) {
    global $o;
    $o = null;
    return new C();
});
$p = new stdClass;
try {
    $o->s = $p;
} catch (Error $e) {
    printf("%s: %s\n", $e::class, $e->getMessage());
}

print "# Nested error (ghost):\n";
$o = $r->newLazyGhost(function ($obj) {
    global $o;
    $o = null;
    return new stdClass;
});
$p = new stdClass;
try {
    $o->s = $p;
} catch (Error $e) {
    do {
        printf("%s: %s\n", $e::class, $e->getMessage());
    } while ($e = $e->getPrevious());
}

print "# Nested error (proxy):\n";
$o = $r->newLazyProxy(function ($obj) {
    global $o;
    $o = null;
    return new stdClass;
});
$p = new stdClass;
try {
    $o->s = $p;
} catch (Error $e) {
    do {
        printf("%s: %s\n", $e::class, $e->getMessage());
    } while ($e = $e->getPrevious());
}
