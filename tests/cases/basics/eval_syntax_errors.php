<?php
$bad = [
    'if(1 > 2',
    '[1, 2,',
    "if(1) { echo 'hello'; ",
    '(1 + 2));',
    '[1, 2]]',
    'if (1) { } }',
    '(1 + 2];',
    '[1, 2)];',
    "if(1) { echo 'a'; )}",
    "if(1 > 2) {\n  echo '1';",
    "[1,\n2,\n3,",
    "{\n  echo '1';\n echo '2';",
    "(1 +\n 2 +\n 3))",
    "[1,\n2,\n3]];",
    "if (1)\n  {\n    }}",
    "(1 +\n\n 2])",
    "[1,\n2,\n3)]",
    "if(1) {\n  echo 'a';\n)}",
];
foreach ($bad as $code) {
    try {
        eval($code);
    } catch (ParseError $e) {
        echo $e->getMessage(), "\n";
    }
}
