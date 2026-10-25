<?php
// php_userstreamop_cast (userspace.c:1397): the warnings for a missing
// stream_cast, a non-stream return, returning itself, and a returned user
// stream whose own cast is missing (cast.c:316 reports that one too).
class base
{
    public $context;
    public $rv;

    public function stream_open($path, $mode, $opened, &$opened_path)
    {
        return true;
    }

    public function stream_eof()
    {
        return false;
    }
}

class casting extends base
{
    public function stream_cast($castas)
    {
        return $this->rv;
    }
}

stream_wrapper_register('casting', 'casting');
stream_wrapper_register('base', 'base');

$fd = fopen('casting://x', 'r');
$plain = fopen('base://x', 'r');

function try_select($fd, $rv)
{
    $d = stream_get_meta_data($fd);
    $d['wrapper_data']->rv = $rv;
    $r = [$fd];
    $w = $e = null;
    try {
        var_dump(stream_select($r, $w, $e, 0));
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}

try_select($fd, false);
try_select($fd, 'foo');
try_select($fd, $fd);
try_select($fd, $plain);
try_select($plain, null);
