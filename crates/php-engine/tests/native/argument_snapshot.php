<?php
class NativeArgumentPayload {
    public function __construct(public string $label) {}
    public function __destruct() { echo 'drop-',$this->label,';'; }
}
function printNativeArgumentResult(array $result): void {
    echo $result[0],':',$result[1],':',$result[2],':';
    echo $result[3]->label,':',$result[4]->label,':',$result[5],';';
}
$left=10; $right=20;
$sourceA=new NativeArgumentPayload('A');
$sourceB=new NativeArgumentPayload('B');
$a=new Fiber(function() use (&$left,&$sourceA) {
    return NativeDemo\after_callback(function() use (&$left,&$sourceA) {
        $sourceA=null; gc_collect_cycles(); Fiber::suspend('a');
        $left+=3; return 'done-a';
    },$left,$sourceA,'extra');
});
$b=new Fiber(function() use (&$right,&$sourceB) {
    return NativeDemo\after_callback(function() use (&$right,&$sourceB) {
        $sourceB=null; gc_collect_cycles(); Fiber::suspend('b');
        $right+=5; return 'done-b';
    },$right,$sourceB);
});
echo $a->start(),':',$b->start(),':';
$a->resume(); printNativeArgumentResult($a->getReturn()); unset($a);
$b->resume(); printNativeArgumentResult($b->getReturn()); unset($b);
try {
    NativeDemo\after_callback(function() { throw new Error('stopped'); },$left,new NativeArgumentPayload('throw'));
} catch (Error $error) { echo $error->getMessage(),';'; }
gc_collect_cycles();
