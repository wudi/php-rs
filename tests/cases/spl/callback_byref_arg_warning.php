<?php
// `zend_call_function`: a by-value argument handed to a by-ref parameter
// warns "must be passed by reference, value given" and is wrapped in a
// reference, so the callee's write does not reach the caller's variable.
function f(&$x)
{
    $x = 5;
}
$x = 1;
call_user_func('f', $x);
var_dump($x);

$data = [[1, 2]];
$cb = new CallbackFilterIterator(new ArrayIterator($data), function (&$current) {
    $current['message'] = 'Test message';
    return true;
});
$cb->rewind();
var_dump($cb->current());
$cb->next();
