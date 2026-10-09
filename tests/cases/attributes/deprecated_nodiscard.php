<?php
// #[\Deprecated] and #[\NoDiscard] semantics (PHP 8.4+)
#[\Deprecated(message: "use new_fn()", since: "8.4")]
function old_fn() { return 1; }

#[\Deprecated]
function plain_old() { return 2; }

#[\NoDiscard]
function compute(): int { return 42; }

echo old_fn(), "\n";
echo @old_fn(), "\n";
echo plain_old(), "\n";
compute();
$x = compute();
echo $x, "\n";
echo compute() + 1, "\n";

class Widget {
    #[\Deprecated(message: "use m2()", since: "8.5")]
    public function m() { return 3; }
    #[\NoDiscard]
    public function n(): int { return 4; }
    #[\Deprecated]
    static function s() { return 5; }
}

$w = new Widget();
echo $w->m(), "\n";
echo $w->n(), "\n";
echo Widget::s(), "\n";
$y = $w->n();
echo $y, "\n";
