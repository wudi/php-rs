<?php
// php_strip_whitespace collapses whitespace runs, drops comments, and keeps
// a space between tokens that were separated by a comment
$f = tempnam(sys_get_temp_dir(), "strip");
file_put_contents($f, "<?php\nclass test {\n\n    /* c */\n\n    function foo () { echo 1; }\n}\n");
var_dump(php_strip_whitespace($f));
file_put_contents($f, "<?php \$x = 1 <<<A\n  a\n  A;\n");
var_dump(php_strip_whitespace($f));
unlink($f);
var_dump(php_strip_whitespace("/nonexistent-strip-file"));
