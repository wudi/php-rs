<?php
declare(strict_types=1);

// An interrupted run must leave the committed prefix visible exactly once.
class WriteRun {
    public int $a = 0, $b = 0, $d = 0;
    public mixed $c = null;
    public function update($n, $value, $next) {
        $this->a = $n + 1;
        $this->b = $value;
        $this->c = $next;
        $this->d = $n;
    }
}
class WatchWrite {
    public function __construct(private WriteRun $target) {}
    public function __destruct() {
        echo "drop ", $this->target->a, " ", $this->target->d, "\n";
        $this->target->a = -1;
    }
}
$o = new WriteRun;
$o->update(1, 2, null);
$o->update(2, 3, new WatchWrite($o));
$o->update(3, 4, 'after');
var_dump($o->a, $o->b, $o->c, $o->d);
try { $o->update(4, 'invalid', null); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
var_dump($o->a, $o->b, $o->c, $o->d);
$alias =& $o->b;
$o->update(5, 6, null);
var_dump($alias, $o->c, $o->d);
unset($o->b);
$o->update(6, 7, false);
var_dump($alias, $o->b, $o->c, $o->d);

// Vary offsets at one site. A property hook can observe and change the prefix.
class OtherRun {
    public $padding = 'pad', $d, $c, $b, $a;
}
class HookRun {
    public $a, $c, $d;
    public int $b {
        set { echo "hook ", $this->a, " ", $value, "\n"; $this->b = $value + 1; }
    }
}
function writeTo($obj, $other, $n) {
    $obj->a = $n;
    $obj->b = $n;
    $obj->c = null;
    $obj->d = 7;
    $other->d = 8;
    var_dump($obj->a, $obj->b, $obj->c, $obj->d, $other->d);
}
$other = new OtherRun;
$hook = new HookRun;
foreach ([$o, $other, $o, $other, $hook, $hook, $o] as $n => $receiver) {
    writeTo($receiver, new WriteRun, $n);
}
var_dump($other->padding);

// A by-reference slot can change the source of a later assignment.
function writeAlias($obj, &$input) {
    $obj->a = 1;
    $obj->b = 2;
    $obj->c = $input;
    $obj->d = 4;
}
$s = 5;
for ($i = 0; $i < 3; ++$i) {
    if ($i === 2) $other->b =& $s;
    writeAlias($other, $s);
    var_dump($s, $other->c);
}

// A rebound closure can have a different write scope at the same site.
class RestrictedRun {
    public $a, $c;
    public private(set) int $b = 0;
}
$write = static function ($dest, $n) {
    $dest->a = $n;
    $dest->b = $n;
    $dest->c = $n;
};
$inside = $write->bindTo(null, RestrictedRun::class);
$restricted = new RestrictedRun;
$inside($restricted, 1);
$inside($restricted, 2);
try { $write($restricted, 3); } catch (Error $e) { echo $e->getMessage(), "\n"; }
var_dump($restricted->a, $restricted->b, $restricted->c);

// An undefined source must warn after the preceding write, before the next.
function writeSource($target, $n) {
    if ($n < 2) $value = $n;
    $target->a = $n;
    $target->b = $value;
    $target->c = $n;
}
$target = new OtherRun;
writeSource($target, 0);
writeSource($target, 1);
set_error_handler(function ($level, $message) use ($target) {
    echo $message, " ", $target->a, " ", $target->b, " ", $target->c, "\n";
    throw new Exception('stop');
});
try { writeSource($target, 2); } catch (Exception $e) { echo $e->getMessage(), "\n"; }
restore_error_handler();
var_dump($target->a, $target->b, $target->c);
