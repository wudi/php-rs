<?php
// stream_set_read_buffer/stream_set_write_buffer: READ_BUFFER is streams.c's
// fallback for every op, so it always succeeds; WRITE_BUFFER needs a stdio
// FILE* (plain_wrapper.c:748), which a memory stream and a fd-based file lack.
$t = fopen('php://temp', 'w+');
var_dump(stream_set_write_buffer($t, 100));
var_dump(stream_set_read_buffer($t, 100));
var_dump(stream_set_read_buffer($t, 0));

$p = popen('true', 'r');
var_dump(stream_set_write_buffer($p, 100), stream_set_read_buffer($p, 100));
pclose($p);

$pr = proc_open('true', [1 => ['pipe', 'w'], 2 => ['pipe', 'w']], $pipes);
var_dump(stream_set_write_buffer($pipes[1], 100), stream_set_read_buffer($pipes[2], 100));

class W
{
    public $context;

    public function stream_open($p, $m, $o, &$op): bool
    {
        return true;
    }

    public function stream_set_option($option, $arg1, $arg2): bool
    {
        echo "option $option $arg1 $arg2\n";
        return $option === 2;
    }
}

stream_wrapper_register('buf', 'W');
$w = fopen('buf://x', 'r');
var_dump(stream_set_write_buffer($w, 64));
var_dump(stream_set_read_buffer($w, 0));
