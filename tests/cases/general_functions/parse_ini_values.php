<?php
// parse_ini_string: whitespace, constants, bool words, quotes and fallbacks
define('QQ', 'zz');
var_dump(parse_ini_string("a = QQ QQ\n"));
var_dump(parse_ini_string("a = E_ALL E_NOTICE\n"));
var_dump(parse_ini_string("a = true \n"));
var_dump(parse_ini_string("a = \t true  \n"));
var_dump(parse_ini_string("a = one  \n"));
var_dump(parse_ini_string("a = 'x' 1\n"));
var_dump(parse_ini_string("a = \"q q\" \"r\"\n"));
var_dump(parse_ini_string("a = \$dollar_sign\$ \n"));
var_dump(parse_ini_string("a = \${undefined_var:-true}\n"));
var_dump(parse_ini_string("a = \${undefined_var:-false}\n"));
var_dump(parse_ini_string("[\"\${undefined_var:-foo}\"]\nb = 1\n", true));
var_dump(parse_ini_string("[MYCONST]\nMYCONST = MYCONST\n", true));
var_dump(parse_ini_string("a = special case\\\n"));
var_dump(parse_ini_string("[sec]\na = 1\n", true, INI_SCANNER_RAW));
