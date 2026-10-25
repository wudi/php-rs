<?php
// userspace.c:1066-1266: unlink/rename/mkdir/rmdir/stream_metadata run on a
// fresh instance of the wrapper class; a missing method warns and only a bool
// return counts.
class W
{
    public $context;

    function unlink($u)
    {
        echo "unlink($u)\n";
        return true;
    }

    function mkdir($d, $m, $o)
    {
        echo "mkdir($d,$m,$o)\n";
        return true;
    }

    function rmdir($d, $o)
    {
        echo "rmdir($d,$o)\n";
        return true;
    }

    function rename($a, $b)
    {
        echo "rename($a,$b)\n";
        return true;
    }

    function stream_metadata($p, $o, $v)
    {
        echo "meta($p,$o,", json_encode($v), ")\n";
        return true;
    }
}
stream_wrapper_register('mw', 'W');
var_dump(unlink('mw://a'));
var_dump(mkdir('mw://d', 0700, true));
var_dump(rmdir('mw://d'));
var_dump(rename('mw://a', 'mw://b'));
var_dump(touch('mw://t', 1000));
var_dump(touch('mw://t'));

class N
{
    public $context;
}
stream_wrapper_register('nn', 'N');
var_dump(unlink('nn://a'));
var_dump(mkdir('nn://d'));
var_dump(rmdir('nn://d'));
var_dump(rename('nn://a', 'nn://b'));
var_dump(touch('nn://t'));
