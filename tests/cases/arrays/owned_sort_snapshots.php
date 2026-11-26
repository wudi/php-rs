<?php
// The independent source snapshot remains intact across nested comparisons.
$values=['third'=>3,'first'=>1,'second'=>2,'duplicate'=>1];
$alias=$values;
$comparisons=0;
uasort($values,function($a,$b) use(&$comparisons) {
    ++$comparisons;
    $inner=['b'=>2,'a'=>1];
    asort($inner);
    return $a<=>$b;
});
echo json_encode($values),':',json_encode($alias),':',$comparisons,"\n";

// A throwing comparison retains the established partial-result behavior.
$values=[7,4,3,2,6,5,1];
$comparisons=0;
try {
    usort($values,function($a,$b) use(&$comparisons) {
        if(++$comparisons===3) throw new RuntimeException('sort comparison stopped');
        return $a<=>$b;
    });
} catch(RuntimeException $exception) { echo $exception->getMessage(),':',$comparisons,':',json_encode($values),"\n"; }
unset($exception);

// Rebuilding the temporary Option slots does not clone child PHP references.
$anchor=11;
$values=['a'=>&$anchor,'b'=>4,'c'=>&$anchor];
asort($values);
$anchor=12;
echo json_encode($values),"\n";
foreach([0,1,3,17,129] as $count) {
    $array=$count?range($count,1):[];
    if($count>3) unset($array[1]);
    sort($array);
    echo $count,':',count($array),':',array_sum($array),"\n";
}
