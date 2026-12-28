<?php
declare(strict_types=1);

// The same call sites return through native code, a nested call and an unwind.
class Reading {
    public static bool $quiet = true;
    public int $value {
        set {
            if (!self::$quiet) {
                if ($value < 0) throw new RangeException;
                ++$value;
            }
            $this->value = $value;
        }
    }
    // With five recursive calls the outer hook is the eighth frame.
    public int $forward {
        set { $this->relay($value, 5); }
    }
    function relay(int $n, int $depth): void {
        if ($depth) {
            $this->relay($n, $depth - 1);
        } else {
            $this->write($n);
        }
    }
    function write(int $n): void {
        static $calls = 0;
        ++$calls;
        $this->value = $n;
    }
    function read() {
        static $reads = 0;
        ++$reads;
        return $this->value ?: null;
    }
    function sample($n) {
        $this->write($n);
        return $this->read();
    }
}

// A boolean or an integer pair alone cannot identify a builtin.
function clockFlag($flag) {
    static $calls = 0;
    if ($flag === null) return $calls;
    ++$calls;
    return $flag;
}
function inspectArgs($a, $b, $flag) {
    return [min($a, $b), max($a, $b), pow($a, $b), json_encode($flag),
            is_float(microtime(clockFlag($flag))), strcmp((string)$a, (string)$b) <=> 0];
}
function encoded(Reading $r, $n) {
    return json_encode($r->sample($n));
}

$r = new Reading;
for ($i = 0; $i < 180; ++$i) {
    $r->forward = $i;
    $last = encoded($r, $i);
    $pair = inspectArgs(2, 3, true);
}
var_dump($last, $pair, inspectArgs(4, 2, false), inspectArgs(1.5, 2, true));
var_dump(clockFlag(null), encoded($r, 0), encoded($r, 7));
$r->forward = 8;
var_dump($r->value);
Reading::$quiet = false;
foreach ([-1, 0, '3', 9] as $n) {
    try { var_dump(encoded($r, $n)); }
    catch (Throwable $e) { echo $e::class, ' ', $r->value, "\n"; }
}
$r->forward = 10;
var_dump($r->value);
