<?php
// iters: 3000
function reflected_argument_benchmark(int ...$values) { return count($values); }
class ReflectedArgumentBenchmark {
    public function count(int ...$values) { return count($values); }
}
$function=new ReflectionFunction('reflected_argument_benchmark');
$method=new ReflectionMethod(ReflectedArgumentBenchmark::class,'count');
$object=new ReflectedArgumentBenchmark;
$values=array_fill(0,32,'17');
$n=3000;
$t=hrtime(true);
for($i=0;$i<$n;++$i) {
    $function->invoke(...$values);
    $method->invoke($object,...$values);
    $method->invokeArgs($object,$values);
}
echo (hrtime(true)-$t)/$n,"\n";
