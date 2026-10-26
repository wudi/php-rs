<?php
// A discarded object is freed at once: churning them must not grow the heap.
// The NEW op's ZEND_LIVE_NEW range is static per op array; recording it on the
// frame once per execution leaked 8 bytes per `new`. Measured inside the
// churning frame (the live range dies with it) and generously bounded: the
// leak was megabytes, the one-time class/allocator setup is a few KB.

// no constructor: NEW jumps straight over the DO_FCALL
$b = memory_get_usage();
for ($i = 0; $i < 200000; $i++) { $x = new stdClass; }
printf("no ctor: %d\n", memory_get_usage() - $b < 65536);

// a constructor argument list is inside the live range too
class C { public function __construct(public $v) {} }
$b = memory_get_usage();
for ($i = 0; $i < 200000; $i++) { $x = new C($i); }
printf("ctor: %d\n", memory_get_usage() - $b < 65536);

// an exception thrown from a constructor releases the unfinished object
class D { public function __construct() { throw new Exception("x"); } }
$b = memory_get_usage();
for ($i = 0; $i < 100000; $i++) { try { new D; } catch (Exception $e) {} }
printf("ctor throw: %d\n", memory_get_usage() - $b < 65536);
