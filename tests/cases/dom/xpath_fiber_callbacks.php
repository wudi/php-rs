<?php
// requires: dom

// Each suspended evaluation keeps its own callback registration table.
function pause_eval(string $name): string {
    return Fiber::suspend("park:$name");
}
function finish_a(): string { return 'only-a'; }
function finish_b(): string { return 'only-b'; }
function xpath_job(string $name): string {
    $doc = new DOMDocument();
    $doc->loadXML("<root name='$name'/>");
    $xpath = new DOMXPath($doc);
    $xpath->registerNamespace('php', 'http://php.net/xpath');
    $xpath->registerPHPFunctions(['pause_eval', 'finish_' . $name]);
    return $xpath->evaluate("concat(php:function('pause_eval', string(/root/@name)), php:function(concat('finish_', /root/@name)))");
}
$a = new Fiber(fn () => xpath_job('a'));
$b = new Fiber(fn () => xpath_job('b'));
echo $a->start(), "\n";
echo $b->start(), "\n";
$a->resume('answer-a');
echo $a->getReturn(), "\n";
$b->resume('answer-b');
echo $b->getReturn(), "\n";
