<?php
$x = 2;
switch ($x) {
    case 1: echo "one\n";
    case 2: echo "two\n";
    case 3: echo "three\n"; break;
    case 4: echo "four\n";
    default: echo "def\n";
}
switch (9) { default: echo "D\n"; break; case 1: echo "one\n"; }
$y = "a";
switch ($y) { case "a": echo "ay\n"; break; default: echo "no\n"; }
for ($i = 0; $i < 5; $i++) { if ($i == 2) continue; if ($i == 4) break; echo "$i\n"; }
$n = 0;
while (true) { $n++; if ($n >= 3) break; }
echo "n=$n\n";
