<?php
// php_pcre.c: with a non-C LC_CTYPE, \w and friends come from
// pcre2_maketables() under that locale, and the cache key gains the locale
// name so every pattern is recompiled after a switch.
var_dump(setlocale(LC_ALL, 'C', 'POSIX'));
var_dump(preg_match('/^\w{6}$/', "a\xe0\xe1\xe7\xe9\xe8"));
var_dump(setlocale(LC_ALL, 'pt_PT', 'pt', 'pt_PT.ISO8859-1', 'portuguese'));
var_dump(preg_match('/^\w{6}$/', "a\xe0\xe1\xe7\xe9\xe8"));
var_dump(preg_match('/\w/', "\xe4"));
var_dump(setlocale(LC_ALL, 'C', 'POSIX'));
var_dump(preg_match('/^\w{6}$/', "a\xe0\xe1\xe7\xe9\xe8"));
var_dump(preg_match('/\w/', "\xe4"));
// the C locale keeps PCRE2's built-in tables, so these stay ASCII
var_dump(preg_match('/[[:alpha:]]/', "\xe4"));
