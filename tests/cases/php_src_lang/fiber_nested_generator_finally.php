<?php
// php-src engine test: fibers/gh9916-003.phpt
$gen = (function() {
    $x = new stdClass;
    try {
        yield from (function () {
            $x = new stdClass;
            try {
                print "Before suspend\n";
                Fiber::suspend();
                print "Not executed\n";
                yield;
            } finally {
                print "Finally (inner)\n";
            }
        })();
        print "Not executed\n";
        yield;
    } finally {
        print "Finally\n";
    }
})();
$fiber = new Fiber(function() use ($gen, &$fiber) {
    $gen->current();
    print "Not executed";
});
$fiber->start();
?>
==DONE==
