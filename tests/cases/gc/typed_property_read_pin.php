<?php
// Compound assignment and inc/dec borrow a typed reference temporarily.
// Those pins must be released so the backing slot stops being a reference
// after the last PHP alias is unset.
class ReadPinCounter {
    public int $value = 0;
}
$counter = new ReadPinCounter();
$alias =& $counter->value;
$counter->value += 1;
++$counter->value;
unset($alias);
var_dump($counter);
