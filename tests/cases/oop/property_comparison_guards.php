<?php
class CompareGuard {
    public mixed $start; public mixed $limit; public int $reads = 0;
    function __get($name) { echo "magic:$name\n"; return 3; }
    function __set($name, $value) { echo "set:$name\n"; $this->limit = $value; }
    function step($other) {
        $out = [];
        foreach ([1, 3, 5, '2', null, 4.5, $this->start] as $n) {
            if ($other->start >= $this->limit) $out[] = 'ge';
            if ($other->start < $this->limit) $out[] = 'lt';
            $out[] = $n >= $this->limit; ++$this->reads;
        }
        return $out;
    }
}
$a = new CompareGuard; $b = new CompareGuard; $a->start = 1; $a->limit = 3; $b->start = 4; $b->limit = 9;
var_export($a->step($b)); echo "\n"; $alias =& $a->limit; $alias = 8; var_export($a->step($b)); echo "\n";
$a->start = null; $a->limit = '3'; var_export($a->step($b)); echo "\n";
class HookedCompare extends CompareGuard {
    function step($other) { foreach ([0, 1] as $n) if ($other->start >= $this->limit) $this->limit = $n + 2; return [$this->start, $this->limit, $this->reads]; }
}
$h = new HookedCompare; unset($h->start); $h->limit = 2;
try { var_export($h->step($b)); echo "\n"; } catch (Throwable $e) { echo get_class($e), "\n"; }
$h->start = 5; $h->limit = 1; var_export($h->step($b)); echo "\n";
