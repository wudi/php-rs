<?php
$events=[];
class InvocationSnapshotString {
    public function __construct(private string $text) {}
    public function __toString(): string {
        global $events,$source;
        $events[]=$this->text; $source=[]; gc_collect_cycles();
        return $this->text;
    }
}
function snapshotInvocation(string ...$values): void { echo implode(',',$values),"\n"; }
class SnapshotInvocationTarget {
    public function call(string ...$values): void { snapshotInvocation(...$values); }
    public static function staticCall(string ...$values): void { snapshotInvocation(...$values); }
}
$function=new ReflectionFunction('snapshotInvocation');
$source=[new InvocationSnapshotString('function'),new InvocationSnapshotString('last')];
$function->invoke(...$source);
$closure=new ReflectionFunction(function(string ...$values) { snapshotInvocation(...$values); });
$source=[new InvocationSnapshotString('closure')];
$closure->invoke(...$source);
$object=new SnapshotInvocationTarget;
$method=new ReflectionMethod(SnapshotInvocationTarget::class,'call');
$source=[new InvocationSnapshotString('method'),new InvocationSnapshotString('tail')];
$method->invoke($object,...$source);
$source=[0=>new InvocationSnapshotString('hole'),2=>new InvocationSnapshotString('end')];
$method->invokeArgs($object,$source);
$static=new ReflectionMethod(SnapshotInvocationTarget::class,'staticCall');
$source=[new InvocationSnapshotString('static')];
$static->invoke(null,...$source);
$static->invokeArgs(null,['left'=>'named','right'=>'last']);
$method->invokeArgs($object,['left'=>'named-method','right'=>'last']);
function snapshotReference(int &$value): int { return ++$value; }
$reference=new ReflectionFunction('snapshotReference');
set_error_handler(function($level,$message) { echo 'warning:',strstr($message,'():',true),"\n"; return true; });
echo $reference->invoke(10),"\n";
restore_error_handler();
$value=20; $arguments=[&$value];
echo $reference->invokeArgs($arguments),':',$value,"\n";
echo implode(',',$events),"\n";
