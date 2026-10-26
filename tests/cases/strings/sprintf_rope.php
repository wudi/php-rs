<?php
// zend_compile_func_sprintf: a constant %s/%d/%% format with one argument per
// placeholder compiles to a rope, so no sprintf frame shows up in a trace
function f($v) {
    return sprintf("%s-%d", $v, 5);
}
class NoStr {}

echo f("x"), "\n";
var_dump(sprintf("100%% of %s", "it"), sprintf("%s%%", "x"), sprintf("%s-%d", "a", 5));
var_dump(sprintf("%s", "plain"), sprintf("const"), sprintf("%s/%s", "a", "b"));
try {
    sprintf("%s-%d", new NoStr(), 1);
} catch (Throwable $e) {
    echo $e->getMessage(), "\n", $e->getTraceAsString(), "\n";
}
// a format the optimizer rejects keeps the sprintf frame
try {
    sprintf("%2\$s", new NoStr());
} catch (Throwable $e) {
    echo $e->getMessage(), "\n";
}
var_dump(sprintf("%s-%s", [], []));
// the rope ops keep the line of the last value expression
var_dump(sprintf(
    '%s-%s',
    "a",
    "b"
));
