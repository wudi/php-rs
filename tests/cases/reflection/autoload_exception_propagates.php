<?php
// `zend_lookup_class` keeps the exception an autoloader threw, so the
// Reflection* constructors must not replace it with "Class ... does not exist"
// (reflection_class_object_ctor's RETURN_THROWS, php_reflection.c:4201).
$dir = sys_get_temp_dir() . '/php-rs-autoload-' . getmypid();
@mkdir($dir);
file_put_contents("$dir/bad.php", "<?php\nclass A { if }\n");
spl_autoload_register(function ($c) use ($dir) {
    require "$dir/bad.php";
});
foreach (['ReflectionClass', 'ReflectionMethod'] as $rc) {
    try {
        $rc === 'ReflectionClass' ? new ReflectionClass('A') : new ReflectionMethod('A', 'b');
    } catch (Throwable $e) {
        // the ", expecting ..." clause is not reproduced: only the class matters here
        echo $rc, ': ', get_class($e), ': ',
            str_starts_with($e->getMessage(), 'syntax error') ? "syntax error\n" : $e->getMessage() . "\n";
    }
}
unlink("$dir/bad.php");
rmdir($dir);
