<?php
// The outer row descriptors retain holes, aliases and unequal input lengths.
$anchor=7;
$left=['first'=>&$anchor,'hole'=>0,'last'=>'tail'];
unset($left['hole']);
$right=[10,20,30];
$rows=array_map(null,$left,$right);
$anchor=8;
echo json_encode($rows),"\n";
$events=[];
$left=[1,2,3];
$right=[10,20,30,40];
$mapped=array_map(function($a,$b) use(&$left,&$right,&$events) {
    $events[]=[$a,$b];
    $left=[];
    $right=[];
    $inner=[3,1,2];
    sort($inner);
    return [$a,$b,$inner[0]];
},$left,$right);
echo json_encode($mapped),':',count($left),':',count($right),':',count($events),"\n";

// Set-operation rows survive nested sorts and stop cleanly on exceptions.
$comparisons=0;
$compare=function($a,$b) use(&$comparisons) {
    ++$comparisons;
    $inner=[2,1];
    sort($inner);
    return $a<=>$b;
};
echo json_encode(array_uintersect(['a'=>3,'b'=>1,'c'=>2],[2,3,4],$compare)),':',$comparisons,"\n";
$comparisons=0;
try {
    array_udiff([4,3,2,1],[2,4],function($a,$b) use(&$comparisons) {
        if(++$comparisons===2) throw new RuntimeException('set comparison stopped');
        return $a<=>$b;
    });
} catch(RuntimeException $exception) { echo $exception->getMessage(),':',$comparisons,"\n"; }
unset($exception);

// Multisort keeps both column snapshots while string comparisons run userland.
class NestedSnapshotSortValue {
    public function __construct(private string $text) {}
    public function __toString(): string {
        $inner=[2,1];
        sort($inner);
        return $this->text;
    }
}
$column=[new NestedSnapshotSortValue('b'),new NestedSnapshotSortValue('a'),new NestedSnapshotSortValue('b')];
$other=['second','first','third'];
array_multisort($column,SORT_ASC,SORT_STRING,$other,SORT_ASC,SORT_STRING);
echo implode(',',array_map(strval(...),$column)),':',implode(',',$other),"\n";
