<?php
function ownedParkedFrame($label) {
    try {
        $received = yield $label.':first';
        yield $label.':'.$received;
        return $label.':return';
    } finally { echo $label,":finally\n"; }
}
$generator=ownedParkedFrame('direct');
echo $generator->current(),"\n";
echo (new ReflectionGenerator($generator))->getFunction()->getName(),"\n";
echo $generator->send('sent'),"\n";
$generator->next(); echo $generator->getReturn(),"\n";
function ownedParkedParent() { return yield from ownedParkedFrame('child'); }
$parent=ownedParkedParent();
echo $parent->current(),"\n";
echo $parent->send('delegated'),"\n";
$parent->next(); echo $parent->getReturn(),"\n";
$closed=ownedParkedFrame('closed'); echo $closed->current(),"\n";
unset($closed); gc_collect_cycles();
$thrown=ownedParkedFrame('thrown'); echo $thrown->current(),"\n";
try { $thrown->throw(new Exception('injected')); }
catch(Exception $error) { echo $error->getMessage(),"\n"; }
$fiber=new Fiber(function() {
    $generator=ownedParkedFrame('fiber');
    Fiber::suspend($generator->current());
    echo $generator->send('resumed'),"\n";
    $generator->next(); echo $generator->getReturn(),"\n";
});
echo $fiber->start(),"\n"; $fiber->resume();
