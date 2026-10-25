<?php
// Every get_iterator() call takes an object-store handle for its C-level
// wrapper (zend_iterator_init), even though no PHP object is created, so the
// handles that follow are numbered around them. The wrapper is released after
// the wrapped object when a level is popped.
function p(string $label): void
{
    echo $label, " ", spl_object_id(new stdClass), "\n";
}

$ai = new ArrayIterator([1, 2]);
p("arrayiterator");
$it = new IteratorIterator($ai);
p("iteratoriterator");
$ap = new AppendIterator;
p("appenditerator");
$ap->append(new ArrayIterator([1]));
p("append");
$li = new LimitIterator($ai, 0, 1);
p("limit");
$ci = new CachingIterator($ai);
p("caching");
$rai = new RecursiveArrayIterator([[1]]);
p("rai");
$rci = new RecursiveCachingIterator($rai);
p("recursivecaching");
$ri = new RegexIterator($ai, '/1/');
p("regex");
$nri = new NoRewindIterator($ai);
p("norewind");
$inf = new InfiniteIterator($ai);
p("infinite");
class F extends FilterIterator
{
    public function accept(): bool { return true; }
}
$f = new F($ai);
p("filter");

$data = [1 => 'val1', [2 => 'val2', [3 => 'val3']], 4 => 'val4'];
$rii = new RecursiveIteratorIterator(new RecursiveArrayIterator($data));
foreach ($rii as $v) {
    p("rii " . $rii->key() . " " . spl_object_id($rii->getInnerIterator()));
}
p("after");
