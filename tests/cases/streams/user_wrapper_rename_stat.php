<?php
// rename() refuses a cross-wrapper move (file.c:1223) and php_stat consults
// its cache before calling the wrapper's url_stat again (filestat.c:1274).
class test
{
    public $context;

    public function rename($from, $to)
    {
        echo "rename $from -> $to\n";
        return true;
    }

    public function url_stat($path, $options)
    {
        echo "url_stat $path\n";
        return ['size' => 31337, 'mode' => 0644];
    }
}
stream_wrapper_register('test', 'test');

var_dump(rename('test://a', 'test://b'));
var_dump(@rename('test://a', 'http://b'));
var_dump(rename('test://a', 'file:///tmp/php-rs-no-such-file'));
var_dump(stat('test://c')['size'], filesize('test://c'), filemtime('test://c'));
clearstatcache();
var_dump(filesize('test://c'));
