<?php
// Destructors run nested calls of their own while the outer result is live.
class LocalDrop {
    function __construct(public $name, private $fail = false) {}
    function __destruct() {
        echo "drop ", $this->name, "\n";
        if ($this->fail) throw new Exception("interrupted");
    }
}
function withLocal($n) {
    $owner = new LocalDrop("map$n");
    return 2*$n;
}
var_dump(array_map('withLocal', [2, 3]));
foreach ([false, true] as $pause) {
    $fiber = new Fiber(function () use ($pause) {
        $local = new LocalDrop("fiber");
        if ($pause) Fiber::suspend("pause");
        return $pause;
    });
    var_dump($fiber->start());
    if ($pause) $fiber->resume();
    var_dump($fiber->getReturn());
}

// A failed return stays owned by the fiber until the fiber is released.
$fiber = new Fiber(function () {
    $local = new LocalDrop("throws", true);
    return new LocalDrop("result");
});
try { $fiber->start(); } catch (Exception $e) { echo $e->getMessage(), "\n"; }
try { var_dump($fiber->getReturn()); } catch (FiberError $e) { echo $e->getMessage(), "\n"; }
echo "unset\n";
unset($fiber);
echo "done\n";

class CloseCall {
    public function __invoke() { return new LocalDrop('callable-result'); }
    function __destruct() { throw new Exception('release callback'); }
}
$fiber = new Fiber(new CloseCall);
try { $fiber->start(); } catch (Exception $e) { echo $e->getMessage(), "\n"; }
echo "unset callback\n";
unset($fiber);
echo "released\n";

// The pending return must survive a switch and an unrelated callback.
class PauseOnDrop {
    function __destruct() { echo Fiber::suspend('pause on return'), "\n"; }
}
$fiber = new Fiber(function () {
    $pause = new PauseOnDrop;
    return new LocalDrop('suspended');
});
var_dump($fiber->start());
var_dump(array_map('withLocal', [5]));
$fiber->resume('resume');
echo $fiber->getReturn()->name, "\n";
unset($fiber);
