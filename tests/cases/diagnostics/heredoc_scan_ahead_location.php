<?php
// zend_language_scanner.l:2801: the heredoc scan-ahead throws this error after
// zend_save_lexical_state cleared CG(compiled_filename), so Zend reports the
// executing location ("[no active file]") and line 0, not the heredoc's body.
$var = 'Bar';
var_dump(<<<TEST
$var
 TEST);
