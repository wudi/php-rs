<?php
// one-byte strings are interned (`zend_string_finit_fast`), and a write to an
// interned string separates instead of mutating it in place
debug_zval_dump(unserialize('s:1:"a";'));
debug_zval_dump(unserialize('s:2:"ab";'));
debug_zval_dump(unserialize('s:0:"";'));
$a = 'a';
$a .= 'b';
debug_zval_dump($a);
