<?php
class P { public function f() { return "F"; } }
$p = new P();
echo $p?->f(), "\n";
$n = null;
echo $n?->f() ?? "null", "\n";
echo $n?->x?->y ?? "deep", "\n";
echo $p?->missing ?? "miss", "\n";
