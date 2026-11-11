<?php
$a = new SplFixedArray;
@$a->first = 'one';
@$a->second = 'two';
$a->__wakeup();
var_dump($a->toArray(), isset($a->first), isset($a->second));
$a->__wakeup();
var_dump($a->toArray());
$b = new SplFixedArray(1);
$b[0] = 42;
@$b->extra = 3;
$b->__wakeup();
var_dump($b->toArray(), $b->extra);
