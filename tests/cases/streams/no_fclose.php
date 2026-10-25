<?php
// A user wrapper's read/write/seek/cast run with PHP_STREAM_FLAG_NO_FCLOSE:
// fclose() from inside them only warns (userspace.c:570). stream_flush and
// stream_close do not, so closing from there really closes the stream.
class Bomb
{
    public $context;

    public function stream_open($path, $mode, $options, &$opened_path): bool
    {
        return true;
    }

    public function stream_read(int $count): false|string|null
    {
        global $s;
        fclose($s);
        return "";
    }

    public function stream_eof(): bool
    {
        global $s;
        fclose($s);
        return false;
    }

    public function stream_cast(int $as)
    {
        global $s;
        fclose($s);
        return false;
    }

    public function stream_flush(): bool
    {
        return false;
    }
}

stream_register_wrapper('bomb', Bomb::class);
$s = fopen('bomb://1', 'r');
fread($s, 1);
var_dump(get_resource_type($s));
$arr = [$s];
$empty = [];
try {
    stream_select($arr, $arr, $empty, 0);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(fflush($s));
var_dump(get_resource_type($s), is_resource($s));

// a wrapper with no stream_flush: fflush() still succeeds
class Quiet
{
    public $context;

    public function stream_open($p, $m, $o, &$op): bool
    {
        return true;
    }
}

stream_register_wrapper('quiet', Quiet::class);
$q = fopen('quiet://x', 'r');
var_dump(fflush($q));
var_dump(fwrite($q, "abc"));
