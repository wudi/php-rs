<?php
// language_scanner.l:2801: the heredoc scan-ahead throws this error after
// save_lexical_state cleared CG(compiled_filename), so PHP reports the
// executing location ("[no active file]") and line 0, not the heredoc's body.
$var = 'Bar';
var_dump(<<<TEST
$var
 TEST);
