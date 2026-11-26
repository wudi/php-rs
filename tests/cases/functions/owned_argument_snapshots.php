<?php
$events=[];
class OwnedVariadicString {
    public function __construct(private string $text) {}
    public function __toString(): string {
        global $events;
        $events[]=$this->text;
        gc_collect_cycles();
        return $this->text;
    }
}
function owned_typed_arguments(string ...$values) { return $values; }
echo json_encode(owned_typed_arguments(new OwnedVariadicString('first'),new OwnedVariadicString('second'))),"\n";
$reflection=new ReflectionFunction('owned_typed_arguments');
$arguments=[new OwnedVariadicString('reflected'),0,new OwnedVariadicString('last')];
unset($arguments[1]);
echo json_encode($reflection->invokeArgs($arguments)),"\n";
echo implode(',',$events),"\n";
function owned_reference_arguments(&...$values) { foreach($values as &$value) ++$value; return $values; }
$first=3; $last=7;
$arguments=[&$first,&$last];
echo json_encode((new ReflectionFunction('owned_reference_arguments'))->invokeArgs($arguments)),':',$first,':',$last,"\n";
function owned_compact_arguments($names) {
    $left=1; $right=2;
    return compact($names);
}
echo json_encode(owned_compact_arguments(['left',['right']])),"\n";
