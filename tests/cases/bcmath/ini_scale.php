<?php
// bcmath.scale INI is registered (PHP_INI_ALL) and rejects out-of-range values
var_dump(ini_get("bcmath.scale"), extension_loaded("bcmath"));
var_dump(ini_set("bcmath.scale", "5"), ini_get("bcmath.scale"), bcdiv("1", "3"));
var_dump(ini_set("bcmath.scale", "-1"), ini_get("bcmath.scale"));
var_dump(ini_set("bcmath.scale", "2147483648"), ini_get("bcmath.scale"));
var_dump(ini_get_all("bcmath")["bcmath.scale"]);
