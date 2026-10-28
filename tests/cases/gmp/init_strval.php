<?php
// gmp_init/gmp_strval: base inference, prefixes, whitespace, errors
var_dump(gmp_strval(gmp_init("0x1f")), gmp_strval(gmp_init("0b101")), gmp_strval(gmp_init("0o17")));
var_dump(gmp_strval(gmp_init("  42  ")), gmp_strval(gmp_init("-0x10")));
var_dump(gmp_strval(gmp_init("ff", 16)), gmp_strval(gmp_init("zz", 36)));
var_dump(gmp_strval(gmp_init(255), 2), gmp_strval(gmp_init(255), -16), gmp_strval(gmp_init(-255), 36));
var_dump(gmp_strval(gmp_init(0), 62), gmp_strval(gmp_init(61), 62));
var_dump(gmp_intval(gmp_init("9223372036854775808")));
var_dump(gmp_intval(gmp_init("-9223372036854775809")));
var_dump((int) gmp_init("9223372036854775808"), (bool) gmp_init(0), (float) gmp_init(3));
try { gmp_init("abc"); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { gmp_init("12", 1); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { gmp_strval(gmp_init(1), 1); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
