<?php
// zend_implement_iterator keeps RecursiveIteratorIterator's C-level iterator
// while the subclass declares none of the Iterator methods, and foreach calls
// that iterator without a call frame. Declaring one switches the class to
// zend_user_it_get_iterator, which calls every method through the table, so
// the inherited internal ones show up as an [internal function] frame.
class NoOverrides extends RecursiveIteratorIterator
{
    public function endchildren(): void { throw new Exception("no overrides"); }
}

class OverridesCurrent extends RecursiveIteratorIterator
{
    public function endchildren(): void { throw new Exception("overrides current"); }
    public function current(): mixed { return parent::current(); }
}

$rai = new RecursiveArrayIterator([[1, 2]]);
foreach ([new NoOverrides($rai), new OverridesCurrent($rai)] as $it) {
    try {
        foreach ($it as $v) {
            echo $v, "\n";
        }
    } catch (Exception $e) {
        echo $e->getMessage(), "\n", $e->getTraceAsString(), "\n";
    }
}
