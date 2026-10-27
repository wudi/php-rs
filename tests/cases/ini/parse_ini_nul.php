<?php
// zend_ini_scanner.l: `<*>[^] { return 0; }` ends the scan at an unmatched
// byte, so a NUL just stops the parser where it stands
var_dump(parse_ini_string("a=1\0b=2"));
var_dump(parse_ini_string("a=1\n\0"));
var_dump(parse_ini_string("\0"));
var_dump(parse_ini_string("a\0=1"));
