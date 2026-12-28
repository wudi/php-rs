<?php
class Collection implements IteratorAggregate {
    public array $items;
    public int $calls = 0;
    public bool $fail = false;
    function getIterator(): ArrayIterator { return new ArrayIterator($this->items); }
    function read(): array {
        ++$this->calls;
        if ($this->fail) throw new RuntimeException('read');
        return $this->items;
    }
    function viaMethod(): ArrayIterator { return new ArrayIterator($this->read()); }
    function framed($items) {
        static $count = 0;
        ++$count;
        return new ArrayObject($items, 0);
    }
    function emptyList() { return new ArrayIterator(); }
    function fixed($size) { return new SplFixedArray($size); }
    function dated($text) { return new DateTimeImmutable($text); }
}
class DateText {
    function __toString(): string {
        $trace = debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS);
        echo implode('/', array_column($trace, 'function')), "\n";
        return '2020-07-05';
    }
}
$c = new Collection();
$c->items = [new stdClass(), 2];
for ($i = 0; $i < 180; ++$i) {
    $a = $c->getIterator();
    $b = $c->viaMethod();
    $d = $c->framed($c->items);
    $e = $c->emptyList();
    $f = $c->fixed(3);
    $g = $c->dated('2024-01-02');
}
echo $c->calls, ':', count($e), ':', count($f), ':', $g->format('Y-m-d'), "\n";
debug_zval_dump($c->items);
$c->items[1] = 4;
$a[1] = 7;
echo $c->items[1], $a[1], $b[1], $d[1], "\n";
echo $c->dated(new DateText())->format('Y-m-d'), "\n";
try { $c->fixed([]); } catch (TypeError $error) {
    echo implode('/', array_column($error->getTrace(), 'function')), "\n";
}
try { $c->fixed(-1); } catch (ValueError $error) {
    echo implode('/', array_column($error->getTrace(), 'function')), "\n";
}
$c->fail = true;
try { $c->viaMethod(); } catch (RuntimeException $error) {
    echo $c->calls, ':', implode('/', array_column($error->getTrace(), 'function')), "\n";
}
$alias =& $c->items;
$alias = [8];
echo $c->getIterator()[0], "\n";
unset($c->items);
try { $c->getIterator(); } catch (Error $error) { echo $error->getMessage(), "\n"; }
