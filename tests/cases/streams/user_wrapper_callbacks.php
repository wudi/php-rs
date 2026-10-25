<?php
// The wrapper callbacks behind the option-style APIs: stream_set_option
// (userspace.c:996), stream_lock (:872), stream_truncate (:943) and
// stream_metadata (:1225).
class base
{
    public $context;

    public function stream_open($path, $mode, $opened, &$opened_path)
    {
        return true;
    }

    public function stream_eof()
    {
        return false;
    }
}

class full extends base
{
    public function stream_set_option($option, $value, $ptrparam)
    {
        echo "set_option $option ", var_export($value, true), " ", var_export($ptrparam, true), "\n";
        return $this->ret ?? true;
    }

    public function stream_lock($mode)
    {
        echo "lock $mode\n";
        return true;
    }

    public function stream_truncate($size)
    {
        echo "truncate $size\n";
        return true;
    }

    public function stream_metadata($path, $option, $value)
    {
        echo "metadata ", str_replace('full://', '', $path), " $option ",
            is_array($value) ? implode(',', $value) : $value, "\n";
        return false;
    }
}

var_dump(stream_wrapper_register('full', 'full'));
var_dump(stream_wrapper_register('base', 'base'));

$fd = fopen('full://foo', 'r');
$plain = fopen('base://foo', 'r');

var_dump(stream_set_blocking($fd, false));
var_dump(stream_set_timeout($fd, 1, 500000));
var_dump(stream_set_write_buffer($fd, 0));
var_dump(stream_set_write_buffer($fd, 4096));
var_dump(stream_set_read_buffer($fd, 0));
$d = stream_get_meta_data($fd);
$d['wrapper_data']->ret = false;
var_dump(stream_set_blocking($fd, true));
var_dump(stream_set_blocking($plain, true));

var_dump(flock($fd, LOCK_EX | LOCK_NB));
var_dump(flock($fd, LOCK_UN));
var_dump(flock($plain, LOCK_SH));

var_dump(ftruncate($fd, 10));
var_dump(ftruncate($plain, 10));

touch('full://t');
chown('full://t', 'nobody');
chown('full://t', 42);
chgrp('full://t', 'staff');
chgrp('full://t', 42);
chmod('full://t', 0755);
