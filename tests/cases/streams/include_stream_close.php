<?php
class W {
    public $context;
    private static $nested = false;
    function stream_open() { echo "open\n"; return true; }
    function stream_read() { return ''; }
    function stream_set_option() {}
    function stream_stat() {}
    function stream_eof() {
        if (!W::$nested) { W::$nested = true; include 'Wrap://'; }
        return true;
    }
    function stream_close() { echo "close\n"; }
}
stream_wrapper_register('Wrap', W::class);
include 'Wrap://';
echo "done\n";
