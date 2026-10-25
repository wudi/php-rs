<?php
// A parse failure in include/require is a catchable ParseError
// (`zenderror` -> zend_throw_exception(zend_ce_parse_error), Zend/zend.c:1247).
$dir = sys_get_temp_dir() . '/php-rs-incparse-' . getmypid();
@mkdir($dir);
file_put_contents("$dir/bad.php", "<?php\nclass A { if }\n");
try {
    include "$dir/bad.php";
} catch (ParseError $e) {
    // only the class matters: the ", expecting ..." clause is not reproduced
    echo get_class($e), ': ', str_starts_with($e->getMessage(), 'syntax error') ? 'syntax error' : $e->getMessage(),
        ' line ', $e->getLine(), "\n";
    echo basename($e->getFile()), "\n";
}
echo "after\n";
unlink("$dir/bad.php");
rmdir($dir);
