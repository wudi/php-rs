<?php
$a = ['x' => 'old'];
$writer = new Fiber(function () use (&$a) {
    $a['x'] .= new class {
        public function __toString(): string {
            Fiber::suspend('writer-ready');
            return '-rhs';
        }
    };
});
var_dump($writer->start());
$reader = new Fiber(function () use (&$a) {
    $out = array_filter($a, function ($value) {
        Fiber::suspend('reader-ready');
        var_dump($value);
        return true;
    });
    var_dump($out);
});
var_dump($reader->start());
$writer->resume();
var_dump($a);
$reader->resume();
