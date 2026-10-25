<?php
// A Closure object's body is a copy with CLOSURE set (plus FAKE_CLOSURE for
// first-class callables), and ReflectionFunction::invoke runs it with the
// bound $this rather than the Closure object
class Alpha {
    public $message = "Valid representation";
    public function bravo() {
        return $this->message;
    }
}

$a = new Alpha();
$m = new ReflectionMethod($a, 'bravo');
$cl = $m->getClosure($a);
$rc = new ReflectionFunction($cl);
var_dump($rc->isClosure(), $rc->isAnonymous());
var_dump($rc->getClosureThis()->message);
var_dump($rc->invoke());

$fn = strlen(...);
$rf = new ReflectionFunction($fn);
var_dump($rf->isClosure(), $rf->isAnonymous());
echo $rf, "\n";

function named() {}
$rn = new ReflectionFunction(named(...));
var_dump($rn->isClosure(), $rn->isAnonymous());
echo $rn, "\n";

// a plain method is not a closure
var_dump((new ReflectionMethod('Alpha', 'bravo'))->isClosure());
