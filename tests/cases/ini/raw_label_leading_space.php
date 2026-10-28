<?php
// a leading space run is part of the LABEL match, and EAT_LEADING_WHITESPACE
// strips it (zend_ini_scanner.l:665, 478) -- in RAW mode too
$ini = "        int = 1\n  str =  a b \n\t\ttabbed=2\n";
var_dump(parse_ini_string($ini, false, INI_SCANNER_RAW));
var_dump(parse_ini_string($ini));
