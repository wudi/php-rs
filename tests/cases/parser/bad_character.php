<?php
// The unexpected byte and the expected tokens depend on the parser lookahead.
foreach ([
    "\x7F echo ;",
    "echo 1;\n\x01",
    "function f\x7F() {}",
    "function f(\r\x7F",
    "class C { \x01 }",
    "namespace N \x7F",
    "switch (1) { \x7F",
    "echo \x00;",
    "\$a\x7Fb = 3;",
    "\$a\x01b = 3;",
    "\$a = ;",
    "\$a = \"\x7F\";",
    // Earlier parser and scanner errors take precedence.
    "\$a = ;\n\$b\x7Fc = 3;",
    "echo 08;\x7F",
    "echo \x7F 08;",
] as $code) {
    try {
        eval($code);
        echo "ok\n";
    } catch (ParseError $e) {
        echo $e->getMessage(), " line ", $e->getLine(), "\n";
    }
}
