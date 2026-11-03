<?php
// T_START_HEREDOC's line is the scanner's lineno after it counted the
// opener's newline, so a parse error at that token reports the next line.
$test = "foo";
$var = prefix<<<"MYLABEL"
test: $test
MYLABEL;
echo $var;
