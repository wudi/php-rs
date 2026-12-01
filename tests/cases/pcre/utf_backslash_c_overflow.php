<?php
// (*UTF) plus \C can report an inverted match span. PHP wraps that length
// and aborts in zend_mm_panic while copying the substring.
var_dump(preg_match_all("/(*UTF)(.*)\\C/", "\u{E0}", $m));
