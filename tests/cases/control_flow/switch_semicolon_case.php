<?php
// `case X;` / `default;` (ZEND_ALT_CASE_SYNTAX) raise an E_DEPRECATED at
// compile time, reported on the line of the case keyword.
switch (1) {
    case 1;
        echo "a\n";
        break;
    default;
        echo "b\n";
}
switch (2):
    case 1;
        echo "c\n";
        break;
    case 2:
        echo "d\n";
        break;
    default;
        echo "e\n";
endswitch;
// plain colons stay silent
switch (3) {
    case 3:
        echo "f\n";
}
