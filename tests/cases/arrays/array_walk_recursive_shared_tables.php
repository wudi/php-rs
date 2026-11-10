<?php
// Zend guards the reference chain, not the array table pointer: sibling
// elements may share one table after copy-on-write and must not look like
// recursion (array.c:1567). WordPress's WP_Query cache-key args hit this.
$shared = ['a' => 1, 'b' => 2];
$args = ['x' => $shared, 'y' => $shared, 'z' => ['nested' => $shared]];
$n = 0;
array_walk_recursive($args, function (&$v, $k) use (&$n) { $n++; $v = $v * 2; });
echo "n=$n\n";
var_dump($args);

// A real by-ref self-reference IS recursion.
$self = ['a' => 1];
$self['me'] = &$self;
try {
    array_walk_recursive($self, function (&$v, $k) {});
    echo "no error\n";
} catch (Error $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
