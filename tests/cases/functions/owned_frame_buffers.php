<?php
function ownedFrameFast($first, $second='default', $third='last') {
    $joined=$first.':'.$second; $tail=$third;
    return [$joined,$tail,func_num_args()];
}
echo json_encode(ownedFrameFast('a','b','c')),"\n";
echo json_encode(ownedFrameFast(third:'named',first:'first')),"\n";
echo json_encode(call_user_func('ownedFrameFast','callback')),"\n";
echo json_encode((new ReflectionFunction('ownedFrameFast'))->invoke('reflection','value')),"\n";
function ownedFrameExtra($first, ...$rest) { return [$first,$rest,func_get_args()]; }
echo json_encode(ownedFrameExtra(...range(0,16))),"\n";
function ownedFrameReference(&$value, $other) {
    $value.=':changed'; return [$other,func_get_args()];
}
$value='before';
echo json_encode(ownedFrameReference($value,'kept')),':',$value,"\n";
function ownedFrameGenerator($first,$second) {
    $local=$first; yield $local; yield $second; return func_get_args();
}
$generator=ownedFrameGenerator('left','right');
echo $generator->current(),"\n";
$reflection=new ReflectionGenerator($generator);
echo $reflection->getTrace(DEBUG_BACKTRACE_IGNORE_ARGS)[0]['function'],"\n";
$generator->next(); echo $generator->current(),"\n";
$generator->next(); echo json_encode($generator->getReturn()),"\n";
