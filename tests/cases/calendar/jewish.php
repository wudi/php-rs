<?php
// Hebrew month names for a common and a leap year.
for ($jd = 347998; $jd < 348010; $jd += 3) {
    echo bin2hex(jdtojewish($jd, true)), "\n";
}
foreach ([[5000, 1], [5001, 1], [5000, 7], [5001, 7], [5000, 13], [5001, 13]] as [$y, $m]) {
    echo "$y/$m ", bin2hex(jdtojewish(jewishtojd($m, 1, $y), true)), "\n";
}
foreach ([0, 2, 4, 8, 14, 15] as $flags) {
    echo $flags, " ", bin2hex(jdtojewish(2452576, true, $flags)), "\n";
}
echo jdtojewish(38245310), "\n";
echo jdtojewish(324542846), "\n";
echo jdtojewish(324542847), "\n";
try {
    echo jdtojewish(1, true), "\n";
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
try {
    echo jewishtojd(1, 1, 5000000000), "\n";
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
for ($y = 5995; $y <= 6004; $y++) {
    echo $y, ":", jewishtojd(7, 1, $y), "\n";
}
var_dump(jewishtojd(0, 1, 5764), jewishtojd(14, 1, 5764), jewishtojd(1, 31, 5764));
