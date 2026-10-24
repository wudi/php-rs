<?php
// `spl_filesystem_object_destroy_object` is the `dtor_obj` handler of every
// spl_directory class: it runs the user __destruct first, then closes the
// stream, so a method call from a later shutdown destructor sees no stream
// (bug79710). A user output handler that throws at shutdown has no execute
// data either, so the exception is uncaught and its report lands in the
// handler's own buffer (bug77751).
class Target
{
    public $sfo;
    public function __construct($sfo) { $this->sfo = $sfo; }
    public function __destruct()
    {
        echo "target dtor\n";
        var_dump($this->sfo->flock(2));
    }
}

class Run
{
    static $sfo;
    static $foo;
    public static function main()
    {
        Run::$sfo = new SplTempFileObject();
        Run::$foo = new Target(Run::$sfo);
    }
}

Run::main();

$logfile = new SplTempFileObject();
ob_start(function ($buffer) use ($logfile) {
    echo "[handler]\n";
    $logfile->fwrite($buffer);
    $logfile->fflush();
    return "";
});
echo "buffered\n";
