<?php
// a byte with no token (Zend's T_BAD_CHARACTER, absent from the grammar) fails
// the parse at that token with the byte named in the message
foreach (["\$a\x7Fb = 3;", "\$a\x01b = 3;", "\$a = ;", "\$a = \"\x7F\";"] as $code) {
    try {
        eval($code);
        echo "ok\n";
    } catch (ParseError $e) {
        echo $e->getMessage(), " line ", $e->getLine(), "\n";
    }
}
// a bad byte later in the file does not hide an earlier syntax error
try {
    eval("\$a = ;\n\$b\x7Fc = 3;");
} catch (ParseError $e) {
    echo $e->getMessage(), " line ", $e->getLine(), "\n";
}