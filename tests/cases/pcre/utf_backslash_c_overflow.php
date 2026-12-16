<?php
// The /u modifier rejects byte matching at compile time on both engines.
// The inline UTF variant has a separate process test in php-cli/tests/pcre.rs.
var_dump(preg_match_all("/(.*)\\C/u", "\u{E0}", $m));
var_dump(preg_last_error() === PREG_INTERNAL_ERROR);
