<?php
// A user-space stream writes one chunk_size piece at a time (streams.c:1204),
// and set_file_buffer() forwards WRITE_BUFFER to the wrapper.
class W
{
    public $context;

    public function stream_open($p, $m, $o, &$op): bool
    {
        return true;
    }

    public function stream_write($data): int
    {
        echo "write ", strlen($data), "\n";
        return strlen($data);
    }

    public function stream_set_option($option, $arg1, $arg2): bool
    {
        echo "option $option $arg1 $arg2\n";
        return false;
    }
}

stream_wrapper_register('ww', 'W');
$f = fopen('ww://x', 'r');
var_dump(set_file_buffer($f, 50));
var_dump(stream_set_chunk_size($f, 4));
var_dump(fwrite($f, "abcdefghij"));
